//! A statement's analysis at compile time: from `reylo/.cache/` when its entry matches the database's
//! schema, else from the engine replayed against the database, else, where the database cannot be
//! reached, from that database's own entry, and where no URL names one, from the newest entry
//! `reylo/.cache/` holds for the statement. The connection is the engine's own (`reylo_engine`),
//! which reads the URL as the loader does, TLS included. A statement built from `reylo/.cache/` without the database's schema to hold it to
//! says so on standard error, once per process and reason, in the loader's words.
//!
//! The cache is the TypeScript loader's (`src/analyze.ts`): the same file names, the same entry and
//! the same schema fingerprint, read by the engine's own query as the loader's engine reads it
//! (`reylo_engine`'s `schema` of each database), so a crate and a package in one directory share it.
//! On SQLite an entry's name holds the functions of the SQLite that reads the file too, so a crate
//! whose SQLite is built with other functions than the package's keeps entries of its own.
//!
//! Each database is behind the feature of its name, which brings its engine and its client, so a
//! crate that runs on one database builds neither of the others. With none on, nothing is read, and
//! the module still builds, for a crate's check.
#![cfg_attr(not(any(feature = "postgres", feature = "mysql", feature = "sqlite")), allow(dead_code, unused_imports, unreachable_code))]

use crate::cache::{cacheable, fails, forget_entry, matching, newest_entry, rank, read_entry, write_entry, ENTRY_VERSION};
use crate::Dialect;
use reylo_engine::project::Project;
use reylo_engine::{AnswerCache, Schema};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlserver"))]
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};
#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlserver", feature = "clickhouse"))]
use reylo_engine::Failure;
#[cfg(feature = "postgres")]
use reylo_engine::postgres::Driven;

/// How long a schema fingerprint is trusted, as the loader trusts one (`SCHEMA_TTL` in
/// `src/analyze.ts`): the statements of one compile are checked against one fingerprint, and a
/// migration shows up in an editor's next expansion within seconds.
const SCHEMA_TTL: Duration = Duration::from_secs(5);
/// How many times a statement is analyzed while the schema moves under its analysis, before the
/// last analysis is given and written nowhere (`ANALYSES` in `src/analyze.ts`).
const ANALYSES: u32 = 3;
/// Once the database is found unreachable, statements are read from `reylo/.cache/` for a minute
/// instead of each paying the connect timeout (`OFFLINE_TTL` in `src/analyze.ts`).
const OFFLINE_TTL: Duration = Duration::from_secs(60);

/// A database's connection and what was learned over it, shared by every statement the macro
/// expands in one process: a compiler's run over a crate, or an editor's macro server for as long
/// as it runs. A cached statement then costs a file read, not a connection and a fingerprint.
struct Session<C, D> {
    url: String,
    require_live: bool,
    conn: Option<C>,
    /// The schema, or why the database could not be reached, and when.
    schema: Option<(Result<Schema, String>, SystemTime)>,
    answers: AnswerCache<D>,
}

impl<C, D> Session<C, D> {
    fn fresh(&self, file: &Path, entry: Option<&Value>, now: SystemTime) -> Option<Result<Schema, String>> {
        let (schema, at) = self.schema.as_ref()?;
        if schema.as_ref().is_ok_and(|schema| crate::cache::needs_recheck(file, entry, &schema.fingerprint, *at)) {
            return None;
        }
        (now.duration_since(*at).ok()? < if schema.is_ok() { SCHEMA_TTL } else { OFFLINE_TTL }).then(|| schema.clone())
    }

    fn learned(&mut self, schema: Result<Schema, String>, at: SystemTime) {
        // The engine's answers describe the old schema too.
        if let (Some((Ok(old), _)), Ok(new)) = (&self.schema, &schema) {
            if old != new {
                self.answers.clear();
            }
        }
        if schema.is_err() {
            self.conn = None;
        }
        self.schema = Some((schema, at));
    }
}

#[cfg(feature = "postgres")]
static POSTGRES: Mutex<Option<Session<Driven, reylo_engine::clients::tokio_postgres::Describe>>> = Mutex::new(None);
#[cfg(feature = "mysql")]
static MYSQL: Mutex<Option<Session<Mysql, reylo_engine::clients::mysql_async::Describe>>> = Mutex::new(None);
#[cfg(feature = "sqlite")]
static SQLITE: Mutex<Option<Session<Sqlite, reylo_engine::clients::rusqlite::Describe>>> = Mutex::new(None);
#[cfg(feature = "sqlserver")]
static SQLSERVER: Mutex<Option<Session<reylo_engine::sqlserver::Session, reylo_engine_core::api::NoDescribe>>> = Mutex::new(None);
#[cfg(feature = "clickhouse")]
static CLICKHOUSE: Mutex<Option<Session<reylo_engine::clickhouse::Session, reylo_engine_core::api::NoDescribe>>> = Mutex::new(None);
/// How the file stood when its schema was read, which the schema is trusted no longer than. A file's
/// session keeps that and no connection: one open on a file in WAL mode holds it
/// shared, so one kept here would hold the app's database for as long as the compiler runs, and on
/// Windows keep it from being deleted.
#[cfg(feature = "sqlite")]
type Sqlite = reylo_engine::sqlite::Stands;
/// The connection, which runs nothing but analyses and the schema's fingerprint, and the session's
/// settings those analyses hold from one to the next.
#[cfg(feature = "mysql")]
type Mysql = (mysql_async::Conn, reylo_engine::clients::mysql_async::Results);
#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlserver"))]
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// The runtime the shared connections live on: its worker keeps a connection's task running
/// between expansions.
#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlserver"))]
fn runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    if RUNTIME.get().is_none() {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().map_err(|e| e.to_string())?;
        let _ = RUNTIME.set(runtime);
    }
    Ok(RUNTIME.get().expect("set above"))
}

/// Do not carry a fingerprint across a change of database or live requirement.
fn session<C, D>(cell: &'static Mutex<Option<Session<C, D>>>, url: &str, require_live: bool) -> MutexGuard<'static, Option<Session<C, D>>> {
    let mut guard = cell.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.as_ref().map_or(true, |s| s.url != url || s.require_live != require_live) {
        *guard = Some(Session { url: url.to_string(), require_live, conn: None, schema: None, answers: AnswerCache::default() });
    }
    guard
}
/// Why a statement has no analysis, and whether that is because its database gave no answer
/// ([`Failure::unreachable`]) and the cache held none, where `reylo generate:rust-sqlx` exits with 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unanalyzed {
    pub message: String,
    pub unreachable: bool,
}

impl Unanalyzed {
    fn unreachable(message: String) -> Unanalyzed {
        Unanalyzed { message, unreachable: true }
    }
}

impl From<String> for Unanalyzed {
    fn from(message: String) -> Unanalyzed {
        Unanalyzed { message, unreachable: false }
    }
}

impl From<reylo_engine::HostError> for Unanalyzed {
    fn from(e: reylo_engine::HostError) -> Unanalyzed {
        Unanalyzed { unreachable: e.kind.gone(), message: e.to_string() }
    }
}

impl From<reylo_engine::ReplayError<reylo_engine::HostError>> for Unanalyzed {
    fn from(e: reylo_engine::ReplayError<reylo_engine::HostError>) -> Unanalyzed {
        Unanalyzed { unreachable: matches!(&e, reylo_engine::ReplayError::Host(host) if host.kind.gone()), message: e.to_string() }
    }
}

impl std::fmt::Display for Unanalyzed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl Dialect {
    fn name(self) -> &'static str {
        match self {
            Dialect::Postgres => "postgres",
            Dialect::Sqlite => "sqlite",
            Dialect::Mysql => "mysql",
            Dialect::Sqlserver => "sqlserver",
            Dialect::Clickhouse => "clickhouse",
        }
    }

    /// What names the analyses the crate's engine gives in `reylo/.cache/`, beside the statement and
    /// the schema, as the loader's engine names its own (its ping's fingerprint), where the crate
    /// builds the database's engine.
    fn fingerprint(self) -> Option<String> {
        match self {
            #[cfg(feature = "postgres")]
            Dialect::Postgres => Some(reylo_engine::postgres::cache_fingerprint()),
            #[cfg(feature = "sqlite")]
            Dialect::Sqlite => Some(reylo_engine::sqlite::cache_fingerprint().to_string()),
            #[cfg(feature = "mysql")]
            Dialect::Mysql => Some(reylo_engine::mysql::cache_fingerprint()),
            #[cfg(feature = "sqlserver")]
            Dialect::Sqlserver => Some(reylo_engine::sqlserver::cache_fingerprint()),
            #[cfg(feature = "clickhouse")]
            Dialect::Clickhouse => Some(reylo_engine::clickhouse::cache_fingerprint()),
            #[allow(unreachable_patterns)]
            _ => None,
        }
    }

    /// The build's error for a database whose feature is off.
    fn off(self) -> String {
        // One with a driver of its own has that driver's.
        let feature = match self {
            Dialect::Sqlserver => "tiberius_0_13",
            Dialect::Clickhouse => "clickhouse_0_15",
            other => other.name(),
        };
        format!("the database URL names {}, and reylo's {feature} feature is off: turn it on in Cargo.toml, as `reylo = {{ version = \"…\", features = [\"{feature}\"] }}`", self.title())
    }

    pub fn title(self) -> &'static str {
        match self {
            Dialect::Postgres => "Postgres",
            Dialect::Sqlite => "SQLite",
            Dialect::Mysql => "MySQL",
            Dialect::Sqlserver => "SQL Server",
            Dialect::Clickhouse => "ClickHouse",
        }
    }

    /// The database the URL's scheme names, read as the type check reads it.
    fn of(url: &str) -> Result<Dialect, String> {
        match reylo_engine::project::dialect_of(url) {
            Some(engine) => Ok(Dialect::of_engine(engine)),
            None => Err("cannot tell the database from the URL's scheme: reylo reads postgres://, postgresql://, mysql://, mariadb://, sqlserver://, mssql://, clickhouse+http://, clickhouse+https://, file: and sqlite: URLs".into()),
        }
    }
}

/// The analysis of `sql` and the database it is for, or the message a build shows for it. The
/// project is the one `dir` is in: the directory of the project its source file is in for the macro's
/// inline SQL, and a `.sql` file's own directory for the generator and a build script. An entry holds the error the type check gives a Postgres
/// session whose DateStyle is not ISO's, for `.run()` in TypeScript, which reads a date as the
/// text the session writes; sqlx reads it in the binary format, which no DateStyle changes, so a
/// build leaves that error out.
pub fn analyze(dir: &Path, sql: &str) -> Result<(Dialect, Value), Unanalyzed> {
    analyze_on(dir, dir, sql, None)
}

/// [`analyze`], with a relative `REYLO_CONFIG` and every path a message names read from `cwd`, on the
/// database `url` names in place of the project's, whose own is then never read:
/// `reylo generate:rust-sqlx --url`.
pub fn analyze_on(dir: &Path, cwd: &Path, sql: &str, url: Option<&str>) -> Result<(Dialect, Value), Unanalyzed> {
    analyze_in(&project(dir, cwd)?, sql, url)
}

/// [`analyze_on`], in a project already found.
pub fn analyze_in(project: &Arc<Found>, sql: &str, url: Option<&str>) -> Result<(Dialect, Value), Unanalyzed> {
    let (dialect, mut analysis) = recorded(project, sql, url)?;
    if let Some(diagnostics) = analysis["diagnostics"].as_array_mut() {
        diagnostics.retain(fails);
    }
    Ok((dialect, analysis))
}

/// The analysis of `sql` as `reylo/.cache/` records it, and the database it is for.
fn recorded(project: &Arc<Found>, sql: &str, url: Option<&str>) -> Result<(Dialect, Value), Unanalyzed> {
    let located = locate(project, url)?;
    let queries = located.cache.join("queries");
    let Some(url) = located.url.clone() else {
        if located.require_live {
            return Err(format!("REYLO_REQUIRE_LIVE=1: {}", located.missing).into());
        }
        // No URL, or an offline build: whichever database the cache holds an analysis of the
        // statement for, since the database a build elsewhere names (CI's, a container's) is never
        // the one the entries were recorded on.
        let Some((dialect, mut entry)) = offline_any_dialect(&queries, sql) else { return Err(located.missing.into()) };
        unverified(&located, &located.source, &entry);
        return Ok((dialect, entry["analysis"].take()));
    };
    let dialect = Dialect::of(&url)?;
    let analysis = match dialect {
        #[cfg(feature = "postgres")]
        Dialect::Postgres => runtime()?.block_on(async {
            let mut guard = session(&POSTGRES, &url, located.require_live);
            postgres(&located, &queries, sql, guard.as_mut().expect("made by session")).await
        })?,
        #[cfg(feature = "sqlite")]
        Dialect::Sqlite => {
            // By the file, since two projects may name two files with one relative URL.
            let target = reylo_engine::project::sqlite_target(&url, &located.root).map_err(|_| located.unreadable())?;
            let mut guard = session(&SQLITE, &target, located.require_live);
            sqlite(&located, &queries, &url, sql, guard.as_mut().expect("made by session"), SystemTime::now())?
        }
        #[cfg(feature = "mysql")]
        Dialect::Mysql => runtime()?.block_on(async {
            let mut guard = session(&MYSQL, &url, located.require_live);
            mysql(&located, &queries, sql, guard.as_mut().expect("made by session")).await
        })?,
        #[cfg(feature = "sqlserver")]
        Dialect::Sqlserver => runtime()?.block_on(async {
            let mut guard = session(&SQLSERVER, &url, located.require_live);
            sqlserver(&located, &queries, sql, guard.as_mut().expect("made by session")).await
        })?,
        #[cfg(feature = "clickhouse")]
        Dialect::Clickhouse => {
            let mut guard = session(&CLICKHOUSE, &url, located.require_live);
            clickhouse(&located, &queries, sql, guard.as_mut().expect("made by session"))?
        }
        #[allow(unreachable_patterns)]
        off => return Err(off.off().into()),
    };
    Ok((dialect, analysis))
}

/// How long a project's database URL is kept: a `direct_url` that runs a command (a cloud
/// provider's short-lived token) runs once in that while, not once per statement.
const URL_TTL: Duration = Duration::from_secs(300);

/// A project, as the CLI and the loader read it.
#[derive(Clone)]
struct Located {
    /// The directory a relative path resolves against: the project file's, else the crate's.
    root: PathBuf,
    /// `.cache/` in the project's `reylo/` directory (the project file's `dir` names another).
    cache: PathBuf,
    /// `direct_url`, else `DATABASE_URL`, from the environment or the `.env` files.
    url: Option<String>,
    /// Where the URL came from, for a message: `"direct_url" in .reylo.yaml, DB_PASSWORD in .env`.
    source: String,
    /// What to say where no URL is set, or an offline build finds no entry.
    missing: String,
    /// The process variable that forced an offline build, if any.
    offline: Option<&'static str>,
    require_live: bool,
    /// Whether the caller named the URL (`--url`), whose database alone answers: never another's entries.
    /// Only SQLite's analysis falls back on entries recorded for another database.
    #[cfg(feature = "sqlite")]
    given: bool,
}

static LOCATED: Mutex<Vec<(Arc<Found>, Instant, Located)>> = Mutex::new(Vec::new());

/// A project as the statements of a crate or a directory share it.
pub struct Found {
    project: Project,
    /// The project file, where a macro may name it to Cargo ([`Project::nameable`]).
    pub settings: Option<PathBuf>,
}

impl std::ops::Deref for Found {
    type Target = Project;

    fn deref(&self) -> &Project {
        &self.project
    }
}

/// A project, and what it was found from: the environment, which it holds, each path that decided
/// which project it is, with whether it was there, and each file read, with its version.
struct Kept {
    code: bool,
    from: PathBuf,
    cwd: PathBuf,
    decided: Vec<(PathBuf, bool)>,
    read: Vec<(PathBuf, Version)>,
    project: Arc<Found>,
}

/// A file's version: when it was written, its length and, on Unix, its inode and when that last changed,
/// as a new file in its place or other permissions change it; none where there is no file.
pub(crate) type Version = Option<(Option<SystemTime>, u64, [i64; 3])>;

pub(crate) fn version(path: &Path) -> Version {
    let file = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        [file.ino() as i64, file.ctime(), file.ctime_nsec()]
    };
    #[cfg(not(unix))]
    let inode = [0; 3];
    Some((file.modified().ok(), file.len(), inode))
}

/// The project of the `.sql` files in `dir`, as `reylo analyze` resolves it (`reylo_engine::project`),
/// with a relative `REYLO_CONFIG` and the paths in messages read from `cwd`. A crate asks for each of
/// its statements in turn, so a project is kept while the environment and every file that decided it
/// are as they were, those that weren't there included: an edit is seen by the next statement, in an
/// editor's macro server too.
pub fn project(dir: &Path, cwd: &Path) -> Result<Arc<Found>, String> {
    project_in(false, dir, cwd, std::env::vars().collect())
}

/// [`project`], for the Rust sources in `folder`, its links resolved, in the crate at `krate`
/// ([`reylo_engine::project::embedded::code_dir`]).
pub fn code_project(folder: &Path, krate: &Path) -> Result<Arc<Found>, String> {
    project_in(true, folder, krate, std::env::vars().collect())
}

fn project_in(code: bool, from: &Path, cwd: &Path, env: HashMap<String, String>) -> Result<Arc<Found>, String> {
    static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
    let mut kept = KEPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(at) = kept.iter().position(|k| k.code == code && k.from == from && k.cwd == cwd) {
        let k = &kept[at];
        if *k.project.environment() == env && k.decided.iter().all(|(path, there)| path.exists() == *there) && k.read.iter().all(|(path, was)| version(path) == *was) {
            return Ok(k.project.clone());
        }
        kept.swap_remove(at);
    }
    let find = || {
        let dir = if code { reylo_engine::project::embedded::code_dir(cwd, from, &env) } else { from.to_path_buf() };
        let mut deciding = reylo_engine::project::deciding(&dir, &env);
        if code {
            deciding.extend(reylo_engine::project::deciding(from, &env));
        }
        deciding.sort();
        deciding.dedup();
        let project = Project::resolve_from(&dir, cwd, env.clone())?;
        let decided: Vec<_> = deciding.into_iter().map(|path| { let there = path.exists(); (path, there) }).collect();
        let read: Vec<_> = project.file.iter().chain(project.env_files()).map(|path| (path.clone(), version(path))).collect();
        let settings = if code { project.nameable() } else { None };
        Ok::<_, String>((Found { project, settings }, decided, read))
    };
    // Twice, so that a project is kept only where it was read between two looks at its files that agree.
    let (_, decided, read) = find()?;
    let (project, decided_since, read_since) = find()?;
    let project = Arc::new(project);
    if decided == decided_since && read == read_since {
        kept.push(Kept { code, from: from.to_path_buf(), cwd: cwd.to_path_buf(), decided, read, project: project.clone() });
    }
    Ok(project)
}

/// `analysis` with the file its statement is in, which each statement is sent with unless the project file
/// says `sqlcommenter: false`. A file outside the project and the crate at `krate` is another crate's, whose macro
/// holds the statement, and its path is this machine's alone.
pub fn sourced(project: &Found, mut analysis: Value, file: &Path, krate: &Path) -> Value {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
    let ours = [&project.root, krate].into_iter().any(|dir| real(file).starts_with(real(dir)));
    if ours && project.config.sqlcommenter.unwrap_or(true) {
        analysis["source"] = source(&project.root, file).into();
    }
    analysis
}

/// `file` from the project's `root`, written with `/`.
fn source(root: &Path, file: &Path) -> String {
    let (root, file) = (root.canonicalize().unwrap_or_else(|_| root.into()), file.canonicalize().unwrap_or_else(|_| file.into()));
    let shared = root.components().zip(file.components()).take_while(|(a, b)| a == b).count();
    let up = root.components().skip(shared).map(|_| std::path::Component::ParentDir);
    let parts: Vec<_> = up.chain(file.components().skip(shared)).map(|part| part.as_os_str().to_string_lossy()).collect();
    parts.join("/")
}

const OFFLINE: [&str; 2] = ["REYLO_OFFLINE", "SQLX_OFFLINE"];

/// Cargo records these values, never the URL. Both the macros and build scripts must track them.
#[doc(hidden)]
pub const BUILD_ENV: [&str; 4] = ["REYLO_ANALYSIS_KEY", "REYLO_REQUIRE_LIVE", OFFLINE[0], OFFLINE[1]];

/// Where the project's analyses are read and kept, and its database: its `direct_url`, else
/// `DATABASE_URL`, unless the caller names another.
fn locate(project: &Arc<Found>, given: Option<&str>) -> Result<Located, String> {
    // Neither an explicit URL nor a migration's shadow may read or replace the project's saved URL.
    let overridden = given.is_some() || project.environment().get(reylo_engine::project::ANALYSIS_URL).is_some_and(|url| !url.is_empty());
    let require_live = project.require_live()?;
    let offline = if given.is_some() { None } else { project.offline(&OFFLINE)? };
    // The URL may run a command, so it is kept per project, for every directory of one, while its
    // files and variables say the same.
    let mut held = LOCATED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, _, located)) = held.iter().find(|(p, at, l)| {
        !overridden && p.root == project.root && l.offline == offline && l.require_live == require_live && at.elapsed() < URL_TTL && p.same_url(project)
    }) {
        return Ok(located.clone());
    }
    // A URL the caller names stands in for the project's, which is left unread, so that neither a
    // command in `direct_url` nor a variable it names can fail. An offline build leaves it unread too.
    let (url, source) = match (given, offline) {
        (Some(url), _) => (Some(url.to_string()), "--url".to_string()),
        (None, Some(name)) => (None, format!("offline ({name} in the environment)")),
        (None, None) => project.analysis_url()?.map_or_else(|| (None, "no database URL is set".into()), |(url, source)| (Some(url), source)),
    };
    let cache = project.home()?.join(".cache");
    let missing = match offline {
        Some(name) => reylo_engine::project::missing_offline(name, &cache_shown(&project.root, &cache)),
        None => project.missing_url(),
    };
    let located = Located {
        root: project.root.clone(),
        cache,
        url,
        source,
        missing,
        offline,
        require_live,
        #[cfg(feature = "sqlite")]
        given: given.is_some(),
    };
    if overridden {
        return Ok(located);
    }
    held.retain(|(p, _, _)| p.root != project.root);
    held.push((project.clone(), Instant::now(), located.clone()));
    Ok(located)
}

// The migration macro needs the same project files without depending on statement analysis.
pub use reylo_engine::project::embedded::{declares_schema, exclude, home, old_lock};

/// The files a statement's analysis depends on beside the statement, which a build script names
/// to Cargo so that a change to one runs it again: the project file, the `.env` files, and the
/// schema and migrations in the project's `reylo/` directory, each where it exists.
pub fn watched(dir: &Path, cwd: &Path) -> Vec<PathBuf> {
    let Ok(project) = project(dir, cwd) else { return Vec::new() };
    // A `dir` that names a variable nothing sets has no files of its own yet; its build is refused, and runs again once a file that may set it changes.
    let own = project.home().map(|home| [home.join("schema.sql"), home.join("migrations"), home.join("reylo.lock")]).into_iter().flatten();
    project.file.iter().cloned().chain(project.env_files().iter().cloned()).chain(own).filter(|p| p.exists()).collect()
}

#[cfg(feature = "postgres")]
async fn postgres(located: &Located, queries: &Path, sql: &str, session: &mut Session<Driven, reylo_engine::clients::tokio_postgres::Describe>) -> Result<Value, Unanalyzed> {
    let statement = statement_key(Dialect::Postgres, sql).expect("the feature builds the engine");
    let server = server(&session.url);
    let own = queries.join(format!("{statement}-{}.json", &sha256(&server)[..16]));
    let entry = read_entry(&own);
    let (schema, destination) = match session.fresh(&own, entry.as_ref(), SystemTime::now()) {
        Some(schema) => (schema, None),
        None => (postgres_schema(session).await?, Some(own.as_path())),
    };
    let mut schema = match schema {
        Ok(schema) => schema,
        Err(why) => return offline(located, queries, &statement, &server, false, &located.cannot_connect(&session.url, &why)),
    };
    if let Some(hit) = matching(destination, entry.as_ref(), reylo_engine::Dialect::Postgres, &schema.fingerprint) {
        return Ok(hit);
    }
    for tries in 1.. {
        let client = match postgres_client(&mut session.conn, &session.url).await {
            Ok(client) => client,
            Err(Failure::Unreachable(why)) => return offline(located, queries, &statement, &server, false, &located.cannot_connect(&session.url, &why)),
            Err(other) => return Err(Unanalyzed::unreachable(other.to_string())),
        };
        // A lock timeout retires the session (`Driven::retired`): the next statement opens another.
        let analysis = client.analyze(None, sql, &mut session.answers).await?;
        let now = postgres_schema(session).await;
        if matches!(now, Ok(Err(_))) {
            // The database gone: the next statement tries it again, rather than a minute offline, with
            // none of the engine's answers, since nothing will tell it whether the schema moved meanwhile.
            session.schema = None;
            session.answers.clear();
        }
        match moved(&schema, now, tries) {
            Moved::No => return remember(&own, entry.as_ref(), Dialect::Postgres, Some(&schema.fingerprint), &analysis),
            Moved::To(now) => schema = now,
            Moved::Unknown => return remember(&own, entry.as_ref(), Dialect::Postgres, None, &analysis),
        }
    }
    unreachable!("the loop returns")
}

/// The schema read now, which the session learns, or why the database could not be reached; the
/// outer error is the build's (a refused login, a URL's bad TLS settings, a failed query).
#[cfg(feature = "postgres")]
async fn postgres_schema(session: &mut Session<Driven, reylo_engine::clients::tokio_postgres::Describe>) -> Result<Result<Schema, String>, Unanalyzed> {
    let at = SystemTime::now();
    let schema = match postgres_client(&mut session.conn, &session.url).await {
        Ok(client) => match client.schema_now().await {
            Ok(schema) => Ok(schema),
            // Lost as it was read, or out of reach: the cache answers.
            Err(e) if e.kind.gone() => Err(e.to_string()),
            Err(e) => return Err(e.into()),
        },
        Err(Failure::Unreachable(why)) => Err(why),
        Err(other) => return Err(Unanalyzed::unreachable(other.to_string())),
    };
    session.learned(schema.clone(), at);
    Ok(schema)
}

/// The session's client, connected again where the server closed it, or where a lock timeout retired it.
#[cfg(feature = "postgres")]
async fn postgres_client<'c>(conn: &'c mut Option<Driven>, url: &str) -> Result<&'c Driven, Failure> {
    if conn.as_ref().map_or(true, |client| client.is_closed() || client.retired()) {
        if let Some(refusal) = reylo_engine::postgres::transaction_pooler(url) {
            return Err(Failure::Error(refusal));
        }
        let retired = conn.as_ref().is_some_and(Driven::retired);
        let client = if retired { reylo_engine::postgres::open_replacement(url).await?.0 } else { reylo_engine::postgres::open_driven(url).await?.0 };
        // Waiting on a table's lock at most as long as the type check does.
        reylo_engine::postgres::bound_lock_wait(&client).await;
        *conn = Some(client);
    }
    Ok(conn.as_ref().expect("connected above"))
}

#[cfg(feature = "mysql")]
async fn mysql(located: &Located, queries: &Path, sql: &str, session: &mut Session<Mysql, reylo_engine::clients::mysql_async::Describe>) -> Result<Value, Unanalyzed> {
    let statement = statement_key(Dialect::Mysql, sql).expect("the feature builds the engine");
    let server = server(&session.url);
    let own = queries.join(format!("{statement}-{}.json", &sha256(&server)[..16]));
    let entry = read_entry(&own);
    let (schema, destination) = match session.fresh(&own, entry.as_ref(), SystemTime::now()) {
        Some(schema) => (schema, None),
        None => (mysql_schema(session).await?, Some(own.as_path())),
    };
    let mut schema = match schema {
        Ok(schema) => schema,
        Err(why) => return offline(located, queries, &statement, &server, false, &located.cannot_connect(&session.url, &why)),
    };
    if let Some(hit) = matching(destination, entry.as_ref(), reylo_engine::Dialect::Mysql, &schema.fingerprint) {
        return Ok(hit);
    }
    for tries in 1.. {
        let (conn, results) = match mysql_conn(&mut session.conn, &session.url).await {
            Ok(conn) => conn,
            Err(Failure::Unreachable(why)) => return offline(located, queries, &statement, &server, false, &located.cannot_connect(&session.url, &why)),
            Err(other) => return Err(Unanalyzed::unreachable(other.to_string())),
        };
        let (analysis, spent) = reylo_engine::clients::mysql_async::analyze_holding(conn, results, sql, &mut session.answers).await;
        // A session the analysis spent is closed, and the next statement opens a new one.
        if spent {
            if let Some((conn, _)) = session.conn.take() {
                let _ = conn.disconnect().await;
            }
        }
        if analysis.is_err() {
            // The connection may be what failed: the next statement opens a new one.
            session.conn = None;
        }
        let analysis = analysis?;
        let now = mysql_schema(session).await;
        if matches!(now, Ok(Err(_))) {
            // The database gone: the next statement tries it again, rather than a minute offline, with
            // none of the engine's answers, since nothing will tell it whether the schema moved meanwhile.
            session.schema = None;
            session.answers.clear();
        }
        match moved(&schema, now, tries) {
            Moved::No => return remember(&own, entry.as_ref(), Dialect::Mysql, Some(&schema.fingerprint), &analysis),
            Moved::To(now) => schema = now,
            Moved::Unknown => return remember(&own, entry.as_ref(), Dialect::Mysql, None, &analysis),
        }
    }
    unreachable!("the loop returns")
}

/// The schema read now, which the session learns, or why the database could not be reached; the
/// outer error is the build's.
#[cfg(feature = "mysql")]
async fn mysql_schema(session: &mut Session<Mysql, reylo_engine::clients::mysql_async::Describe>) -> Result<Result<Schema, String>, Unanalyzed> {
    let at = SystemTime::now();
    // A kept connection the server has since dropped fails the fingerprint: once more on a new one.
    let kept = session.conn.is_some();
    let mut rows = mysql_fingerprint(&mut session.conn, &session.url).await;
    if kept && matches!(rows, Ok(Err(_))) {
        session.conn = None;
        rows = mysql_fingerprint(&mut session.conn, &session.url).await;
    }
    let schema = match rows {
        Ok(Ok(schema)) => Ok(schema),
        // Lost as it was read, or out of reach: the cache answers.
        Ok(Err(e)) if reylo_engine::clients::mysql_async::lost(&e) => Err(format!("the schema fingerprint failed: {e}")),
        Ok(Err(e)) => return Err(format!("the schema fingerprint failed: {e}").into()),
        Err(Failure::Unreachable(why)) => Err(why),
        Err(other) => return Err(Unanalyzed::unreachable(other.to_string())),
    };
    session.learned(schema.clone(), at);
    Ok(schema)
}

/// The schema's fingerprint as the loader's engine reads it; the outer error is a database that
/// cannot be reached.
#[cfg(feature = "mysql")]
async fn mysql_fingerprint(conn: &mut Option<Mysql>, url: &str) -> Result<Result<reylo_engine::Schema, mysql_async::Error>, Failure> {
    let (conn, _) = mysql_conn(conn, url).await?;
    Ok(reylo_engine::mysql::schema(conn).await)
}

/// The session's connection, opened where there is none.
#[cfg(feature = "mysql")]
async fn mysql_conn<'c>(conn: &'c mut Option<Mysql>, url: &str) -> Result<&'c mut Mysql, Failure> {
    if conn.is_none() {
        let mut opened = reylo_engine::mysql::open(url).await?.0;
        // Waiting on a table's lock at most as long as the type check does.
        reylo_engine::mysql::bound_lock_wait(&mut opened).await;
        *conn = Some((opened, Default::default()));
    }
    Ok(conn.as_mut().expect("connected above"))
}

#[cfg(feature = "sqlserver")]
async fn sqlserver(located: &Located, queries: &Path, sql: &str, session: &mut Session<reylo_engine::sqlserver::Session, reylo_engine_core::api::NoDescribe>) -> Result<Value, Unanalyzed> {
    let statement = statement_key(Dialect::Sqlserver, sql).expect("the feature builds the engine");
    let server = reylo_engine_core::url::sqlserver::Connection::parse(&session.url).map_err(|why| format!("cannot read the SQL Server connection ({}): {why}", located.source))?.name();
    let own = queries.join(format!("{statement}-{}.json", &sha256(&server)[..16]));
    let entry = read_entry(&own);
    let (schema, destination) = match session.fresh(&own, entry.as_ref(), SystemTime::now()) {
        Some(schema) => (schema, None),
        None => (sqlserver_schema(session).await?, Some(own.as_path())),
    };
    let mut schema = match schema {
        Ok(schema) => schema,
        Err(why) => return offline(located, queries, &statement, &server, false, &located.cannot_connect(&session.url, &why)),
    };
    if let Some(hit) = matching(destination, entry.as_ref(), reylo_engine::Dialect::Sqlserver, &schema.fingerprint) {
        return Ok(hit);
    }
    for tries in 1.. {
        let analysis = match sqlserver_conn(&mut session.conn, &session.url).await {
            Ok(conn) => conn.analyze(sql).await,
            Err(e) => Err(e),
        };
        let analysis = match analysis {
            Ok(analysis) => analysis,
            Err(failed) => {
                // The connection may be what failed: the next statement opens a new one.
                session.conn = None;
                return match failed {
                    Failure::Unreachable(why) => offline(located, queries, &statement, &server, false, &located.cannot_connect(&session.url, &why)),
                    other => Err(Unanalyzed { unreachable: other.unreachable(), message: other.to_string() }),
                };
            }
        };
        let now = sqlserver_schema(session).await;
        if matches!(now, Ok(Err(_))) {
            // The database gone: the next statement tries it again, rather than a minute offline.
            session.schema = None;
        }
        match moved(&schema, now, tries) {
            Moved::No => return remember(&own, entry.as_ref(), Dialect::Sqlserver, Some(&schema.fingerprint), &analysis),
            Moved::To(now) => schema = now,
            Moved::Unknown => return remember(&own, entry.as_ref(), Dialect::Sqlserver, None, &analysis),
        }
    }
    unreachable!("the loop returns")
}

/// The schema read now, which the session learns, or why the database could not be reached; the
/// outer error is the build's.
#[cfg(feature = "sqlserver")]
async fn sqlserver_schema(session: &mut Session<reylo_engine::sqlserver::Session, reylo_engine_core::api::NoDescribe>) -> Result<Result<Schema, String>, Unanalyzed> {
    let at = SystemTime::now();
    // One opened now that fails says that the database can't be reached; an open one is opened again by the engine.
    let read = match sqlserver_conn(&mut session.conn, &session.url).await {
        Ok(conn) => conn.schema().await,
        Err(e) => Err(e),
    };
    let schema = match read {
        Ok(schema) => Ok(schema),
        Err(Failure::Unreachable(why)) => Err(why),
        Err(other) if other.unreachable() => return Err(Unanalyzed::unreachable(other.to_string())),
        Err(other) => return Err(format!("the schema fingerprint failed: {other}").into()),
    };
    // The engine keeps its own answers, which describe the old schema too.
    if let (Some((Ok(old), _)), Ok(new), Some(conn)) = (&session.schema, &schema, &mut session.conn) {
        if old != new {
            conn.forget();
        }
    }
    session.learned(schema.clone(), at);
    Ok(schema)
}

/// The session's connection, opened where there is none.
#[cfg(feature = "sqlserver")]
async fn sqlserver_conn<'c>(conn: &'c mut Option<reylo_engine::sqlserver::Session>, url: &str) -> Result<&'c mut reylo_engine::sqlserver::Session, Failure> {
    if conn.is_none() {
        *conn = Some(reylo_engine::sqlserver::Session::open(url).await?);
    }
    Ok(conn.as_mut().expect("connected above"))
}

/// ClickHouse's own engine says which schema it analyzed against, by each server that answered it, since a load
/// balancer may send one request to a replica that hasn't the newest migration yet.
#[cfg(feature = "clickhouse")]
fn clickhouse(located: &Located, queries: &Path, sql: &str, session: &mut Session<reylo_engine::clickhouse::Session, reylo_engine_core::api::NoDescribe>) -> Result<Value, Unanalyzed> {
    let statement = statement_key(Dialect::Clickhouse, sql).expect("the feature builds the engine");
    let server = server(&session.url);
    let own = queries.join(format!("{statement}-{}.json", &sha256(&server)[..16]));
    let entry = read_entry(&own);
    let (schema, destination) = match session.fresh(&own, entry.as_ref(), SystemTime::now()) {
        Some(schema) => (schema, None),
        None => (clickhouse_schema(session)?, Some(own.as_path())),
    };
    let mut schema = match schema {
        Ok(schema) => schema,
        Err(why) => return offline(located, queries, &statement, &server, false, &located.cannot_connect(&session.url, &why)),
    };
    if let Some(hit) = matching(destination, entry.as_ref(), reylo_engine::Dialect::Clickhouse, &schema.fingerprint) {
        return Ok(hit);
    }
    for tries in 1.. {
        let (at, last) = (SystemTime::now(), tries >= ANALYSES);
        let analyzed = clickhouse_conn(&mut session.conn, &session.url).and_then(|conn| conn.analyze_for(sql, Some(&schema.fingerprint)));
        let (analysis, kept, after, again) = match analyzed {
            Ok(analyzed) => analyzed,
            Err(failed) => {
                // The connection may be what failed: the next statement opens a new one.
                session.conn = None;
                return match failed {
                    Failure::Unreachable(why) => offline(located, queries, &statement, &server, false, &located.cannot_connect(&session.url, &why)),
                    other => Err(Unanalyzed { unreachable: other.unreachable(), message: other.to_string() }),
                };
            }
        };
        match after {
            Some(fingerprint) if fingerprint != schema.fingerprint && !last => {
                schema = Schema { fingerprint, stamp: None };
                session.learned(Ok(schema.clone()), at);
            }
            _ if kept => return remember(&own, entry.as_ref(), Dialect::Clickhouse, Some(&schema.fingerprint), &analysis),
            _ if again && !last => {}
            _ => return remember(&own, entry.as_ref(), Dialect::Clickhouse, None, &analysis),
        }
    }
    unreachable!("the loop returns")
}

/// The schema read now, which the session learns, or why the database could not be reached; the
/// outer error is the build's.
#[cfg(feature = "clickhouse")]
fn clickhouse_schema(session: &mut Session<reylo_engine::clickhouse::Session, reylo_engine_core::api::NoDescribe>) -> Result<Result<Schema, String>, Unanalyzed> {
    let at = SystemTime::now();
    let schema = match clickhouse_conn(&mut session.conn, &session.url).and_then(|conn| conn.schema()) {
        Ok(schema) => Ok(schema),
        Err(Failure::Unreachable(why)) => Err(why),
        Err(other) if other.unreachable() => return Err(Unanalyzed::unreachable(other.to_string())),
        Err(other) => return Err(format!("the schema fingerprint failed: {other}").into()),
    };
    session.learned(schema.clone(), at);
    Ok(schema)
}

/// The session's connection, opened where there is none.
#[cfg(feature = "clickhouse")]
fn clickhouse_conn<'c>(conn: &'c mut Option<reylo_engine::clickhouse::Session>, url: &str) -> Result<&'c mut reylo_engine::clickhouse::Session, Failure> {
    if conn.is_none() {
        *conn = Some(reylo_engine::clickhouse::Session::open(url)?);
    }
    Ok(conn.as_mut().expect("connected above"))
}

/// `session` is the file's, by the target its URL names, and `now` is when the statement is asked for.
#[cfg(feature = "sqlite")]
fn sqlite(located: &Located, queries: &Path, url: &str, sql: &str, session: &mut Session<Sqlite, reylo_engine::clients::rusqlite::Describe>, now: SystemTime) -> Result<Value, Unanalyzed> {
    let statement = statement_key(Dialect::Sqlite, sql).expect("the feature builds the engine");
    let path = PathBuf::from(reylo_engine::project::sqlite_path(url, &located.root).map_err(|_| located.unreadable())?);
    let server = reylo_engine::project::sqlite_name(url, &located.root).map_err(|_| located.unreadable())?;
    // A file that is gone is a database that cannot be reached: the entries are used as they are.
    if !path.exists() {
        return offline(located, queries, &statement, &server, !located.given, &located.cannot_connect(url, "it does not exist"));
    }
    let own = queries.join(format!("{statement}-{}.json", &sha256(&server)[..16]));
    let entry = read_entry(&own);
    let file = reylo_engine::sqlite::ReadableFile::new(&session.url);
    let stands = file.stands(now);
    if stands.is_some() && session.conn == stands {
        if let Some(Ok(schema)) = session.fresh(&own, entry.as_ref(), now) {
            if let Some(hit) = matching(None, entry.as_ref(), reylo_engine::Dialect::Sqlite, &schema.fingerprint) {
                return Ok(hit);
            }
        }
    }
    // rusqlite can append the full URI, including its query, to an open error.
    let conn = file.open().map_err(|e| {
        Unanalyzed::unreachable(match e.sqlite_error() {
            Some(code) => format!("cannot open {}: {code}", path.display()),
            None => format!("cannot open {}", path.display()),
        })
    })?;
    let mut schema = sqlite_schema(&conn, session, now)?;
    // As it stood before the schema was read, so that a change made meanwhile has it read again.
    session.conn = stands;
    if let Some(hit) = matching(Some(&own), entry.as_ref(), reylo_engine::Dialect::Sqlite, &schema.fingerprint) {
        return Ok(hit);
    }
    for tries in 1.. {
        let analysis = reylo_engine::clients::rusqlite::analyze(&conn, sql, &mut session.answers).map_err(|e| e.to_string())?;
        // The file's schema stamp moves with every change to its schema, so a stamp that moved is a
        // schema that changed in between, even one changed back to the same fingerprint.
        match moved(&schema, sqlite_schema(&conn, session, now).map(Ok).map_err(Unanalyzed::from), tries) {
            Moved::No => return remember(&own, entry.as_ref(), Dialect::Sqlite, Some(&schema.fingerprint), &analysis),
            Moved::To(now) => schema = now,
            Moved::Unknown => return remember(&own, entry.as_ref(), Dialect::Sqlite, None, &analysis),
        }
    }
    unreachable!("the loop returns")
}

/// The schema's fingerprint and stamp, read now, as the loader's engine reads them, which the
/// session learns.
#[cfg(feature = "sqlite")]
fn sqlite_schema<C, D>(conn: &rusqlite::Connection, session: &mut Session<C, D>, now: SystemTime) -> Result<Schema, String> {
    let schema = reylo_engine::sqlite::schema(conn).map_err(|e| format!("the schema fingerprint failed: {e}"))?;
    session.learned(Ok(schema.clone()), now);
    Ok(schema)
}

/// Where the database cannot be reached (`found` says which, and why): this server's entry for the
/// statement, else, where `others` allows, the newest of any. A URL that names a server and fails
/// reads that server's entry alone, since another's says nothing of the database the URL asks for,
/// and a mistyped host would otherwise build from whichever database was analyzed last. A database
/// that is a file has no server to mistake: its project built elsewhere, as in a container, names
/// the same file at another path (`#offlineEntry` in `src/analyze.ts`).
fn offline(located: &Located, queries: &Path, statement: &str, server: &str, others: bool, found: &str) -> Result<Value, Unanalyzed> {
    if located.require_live {
        return Err(Unanalyzed::unreachable(format!("REYLO_REQUIRE_LIVE=1: {found}")));
    }
    let entry = offline_entry(queries, statement, server, others).map_err(|next| Unanalyzed::unreachable(format!("{}{}; {} {next}.", found[..1].to_uppercase(), &found[1..], located.cache_name())))?;
    unverified(located, found, &entry);
    Ok(entry["analysis"].clone())
}

/// The entry a build with no URL reads: the first database's that types the statement, else the
/// first's that refuses it.
fn offline_any_dialect(queries: &Path, sql: &str) -> Option<(Dialect, Value)> {
    [Dialect::Postgres, Dialect::Sqlite, Dialect::Mysql, Dialect::Sqlserver, Dialect::Clickhouse]
        .into_iter()
        .filter_map(|dialect| Some((dialect, newest_entry(queries, &statement_key(dialect, sql)?)?)))
        .min_by_key(|(_, entry)| !rank(entry).0)
}

/// The entry `offline` builds from, or what the cache holds instead and what to do about it.
fn offline_entry(queries: &Path, statement: &str, server: &str, others: bool) -> Result<Value, &'static str> {
    if let Some(entry) = read_entry(&queries.join(format!("{statement}-{}.json", &sha256(server)[..16]))) {
        return Ok(entry);
    }
    match newest_entry(queries, statement) {
        Some(entry) if others => Ok(entry),
        // Another database's analysis is no answer for the one the URL names.
        Some(_) => Err("has this statement's analysis from another database only, which a build reads where no database URL is set: build once where this database can be reached, or build with no URL"),
        None => Err("has no analysis of this statement, so build once where the database can be reached"),
    }
}

/// The cache as a message names it, from the project's root: `reylo/.cache`.
fn cache_shown(root: &Path, cache: &Path) -> String {
    cache.strip_prefix(root).map_or_else(|_| cache.display().to_string(), |p| p.to_string_lossy().replace('\\', "/"))
}

impl Located {
    /// The cache as a message names it, from the project's root: `reylo/.cache`.
    fn cache_name(&self) -> String {
        cache_shown(&self.root, &self.cache)
    }

    /// The build's error for a SQLite URL that names no file.
    #[cfg(feature = "sqlite")]
    fn unreadable(&self) -> String {
        format!("Cannot read the SQLite URL ({}). Check the host and path.", self.source)
    }

    /// Where the database was looked for, and where its URL came from; never the credentials.
    fn cannot_connect(&self, url: &str, why: &str) -> String {
        match Dialect::of(url) {
            Ok(Dialect::Sqlite) => format!("cannot open the database {} ({}): {why}", reylo_engine::project::sqlite_path(url, &self.root).unwrap_or_default(), self.source),
            Ok(Dialect::Sqlserver) => format!("cannot connect to the database at {} ({}): {why}", reylo_engine_core::url::sqlserver::shown(url), self.source),
            Ok(Dialect::Postgres | Dialect::Mysql | Dialect::Clickhouse) | Err(_) => format!("cannot connect to the database at {} ({}): {why}", place(url), self.source),
        }
    }
}

/// The database as a person names it: its host, port and database.
fn place(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else { return "the database".to_string() };
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    // The query's host and database, decoded, the last of each, as the engine reads them: a host
    // where the URL names none, and a database whatever the path says, as `?dbname=` names one.
    let param = |name: &str| query.split('&').filter_map(|p| p.split_once('=')).filter(|(n, _)| decoded(n) == name).map(|(_, v)| decoded(v)).last();
    // The query's host and port replace the URL's own, as the engine reads them.
    let (own_host, own_port) = match host.rsplit_once(':') {
        Some((name, port)) if !host.contains(',') && !port.contains(']') => (name, Some(port)),
        _ => (host, None),
    };
    let name = param("host").unwrap_or_else(|| if own_host.is_empty() { "localhost".to_string() } else { own_host.to_string() });
    let host = match param("port").filter(|p| !p.is_empty()).or_else(|| own_port.map(String::from)) {
        Some(port) => format!("{name}:{port}"),
        None => name,
    };
    match param("dbname") {
        Some(dbname) => format!("{host}/{dbname}"),
        None => format!("{host}{path}"),
    }
}

/// Says that a statement was built from `entry` in the cache without the database's schema to hold
/// it to, once per process and reason, as the loader says it (`warnUnverified` in `src/loader.ts`):
/// on standard error, or as a warning Cargo shows where a build script asked, whose standard error
/// Cargo keeps to itself.
fn unverified(located: &Located, found: &str, entry: &Value) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if said.iter().any(|s| s == found) {
        return;
    }
    said.push(found.to_string());
    let line = unverified_line(found, &located.cache_name(), entry);
    // Cargo sets HOST and TARGET for a build script alone.
    if std::env::var_os("HOST").is_some() && std::env::var_os("TARGET").is_some() {
        println!("cargo:warning={line}");
    } else {
        eprintln!("{line}");
    }
}

fn unverified_line(found: &str, cache: &str, entry: &Value) -> String {
    let day = entry["analyzedAt"].as_u64().or_else(|| entry["at"].as_u64()).map_or_else(String::new, |at| format!(", analyzed {}", utc_day(at)));
    format!("reylo: {found}; building from {cache}/{day}")
}

/// The UTC day of a time in milliseconds since 1970, as `YYYY-MM-DD` (the proleptic Gregorian
/// calendar's, by days from the epoch).
fn utc_day(ms: u64) -> String {
    let z = (ms / 86_400_000) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Whether the schema's fingerprint moved during an analysis made under `schema`, read again once it
/// ended (`#analyze` in `src/analyze.ts`). The fingerprint read before it may be as old as
/// `SCHEMA_TTL`, and an entry labelled with one a migration has since moved would be served to a
/// database that still has the old schema, or has gone back to it.
enum Moved {
    /// The entry is written under it.
    No,
    /// The statement is analyzed again, on the schema as it is now (the session dropped the engine's answers).
    To(Schema),
    /// The database could not be read, or the schema kept moving: the analysis is given, and written nowhere.
    Unknown,
}

fn moved(schema: &Schema, now: Result<Result<Schema, String>, Unanalyzed>, tries: u32) -> Moved {
    match now {
        Ok(Ok(now)) if now == *schema => Moved::No,
        Ok(Ok(now)) if tries < ANALYSES => Moved::To(now),
        _ => Moved::Unknown,
    }
}

/// The analysis as the build reads it, and written to `file` under `schema` where there is one,
/// unless it carries an error no analysis is kept with: the server's own rather than the
/// statement's, or a privilege's, which a grant does not move the schema's fingerprint for
/// (`reylo_engine::server_errors::kept`).
fn remember(file: &Path, observed: Option<&Value>, dialect: Dialect, schema: Option<&str>, analysis: &reylo_engine::Analysis) -> Result<Value, Unanalyzed> {
    let engine = match dialect {
        Dialect::Postgres => reylo_engine::Dialect::Postgres,
        Dialect::Mysql => reylo_engine::Dialect::Mysql,
        Dialect::Sqlite => reylo_engine::Dialect::Sqlite,
        Dialect::Sqlserver => reylo_engine::Dialect::Sqlserver,
        Dialect::Clickhouse => reylo_engine::Dialect::Clickhouse,
    };
    let analysis = serde_json::to_value(analysis).map_err(|e| e.to_string())?;
    // An entry of an older schema is no answer where the database now refuses the statement, so a
    // build with the database out of reach does not build from it.
    let kept = cacheable(engine, &analysis);
    if schema.is_some() && !kept {
        forget_entry(file, observed);
    }
    if let Some(schema) = schema.filter(|_| kept) {
        write_entry(file, observed, engine, schema, &analysis);
    }
    Ok(analysis)
}

/// The first half of an entry's file name, as `src/analyze.ts` hashes it: the engine's hash of
/// its sources is in it, so an entry another engine wrote is not read.
fn statement_key(dialect: Dialect, sql: &str) -> Option<String> {
    Some(sha256(&json!([ENTRY_VERSION, dialect.fingerprint()?, dialect.name(), sql]).to_string())[..32].to_string())
}

/// The server, without credentials: the scheme, the user, the host and port, the database, and the
/// URL's parameters that choose the server or the database, as `#server` in `src/analyze.ts` names
/// it (both are held to entry-name-cases.json). A name is matched decoded, as the engine and the
/// loader's bridge to a Unix socket read it. A name and its value are kept as written, since each
/// reader of the URL decodes a value its own way, so that a database written two ways is at most
/// analyzed again under a name of its own. They keep the URL's order, which decides which of
/// `socket` and `socketPath` the engine opens. The URL alone names the connection: no variable of
/// the environment is part of it.
#[cfg(any(feature = "postgres", feature = "mysql", feature = "clickhouse"))]
fn server(url: &str) -> String {
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    let (scheme, rest) = base.split_once("://").unwrap_or(("", base));
    let (authority, path) = rest.split_once('/').map_or((rest, String::new()), |(a, p)| (a, format!("/{p}")));
    let (user, host) = authority.rsplit_once('@').map_or(("", authority), |(u, h)| (u.split(':').next().unwrap_or(""), h));
    // libpq's, as the engine reads them, and mysql2's socket (`CHOOSING` in `src/analyze.ts`).
    let choosing: &[&str] = match Dialect::of(url) {
        Ok(Dialect::Postgres) => &["dbname", "host", "hostaddr", "options", "port", "user"],
        Ok(Dialect::Mysql) => &["socket", "socketPath"],
        Ok(Dialect::Clickhouse) => &["ch_database", "clickhouse_setting_database", "http_header_x-clickhouse-database", "pathname"],
        Ok(Dialect::Sqlite | Dialect::Sqlserver) | Err(_) => &[],
    };
    // HTTP compares a header's name in any case.
    let cased = |name: String| if name.to_ascii_lowercase().starts_with("http_header_") { name.to_ascii_lowercase() } else { name };
    let listed = |pair: &str| cased(decoded(pair.split('=').next().unwrap_or_default()));
    let chosen: Vec<&str> = query.split('&').filter(|pair| choosing.contains(&listed(pair).as_str())).collect();
    let query = if chosen.is_empty() { String::new() } else { format!("?{}", chosen.join("&")) };
    format!("{scheme}://{user}@{host}{path}{query}")
}

/// A URL parameter's name decoded as `decodeURIComponent` decodes it, or as written where that
/// throws: a `%` that starts no escape, or escapes that are no UTF-8.
fn decoded(value: &str) -> String {
    let hex = |at: usize| value.as_bytes().get(at).and_then(|b| char::from(*b).to_digit(16));
    let mut bytes = Vec::with_capacity(value.len());
    let mut at = 0;
    while let Some(&b) = value.as_bytes().get(at) {
        if b != b'%' {
            bytes.push(b);
            at += 1;
            continue;
        }
        let (Some(high), Some(low)) = (hex(at + 1), hex(at + 2)) else { return value.to_string() };
        bytes.push((high * 16 + low) as u8);
        at += 3;
    }
    String::from_utf8(bytes).unwrap_or_else(|_| value.to_string())
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::{exclude, home, newest_entry, offline_entry, old_lock, place, read_entry, sha256, source, unverified_line, utc_day, Path, ENTRY_VERSION};
    use serde_json::json;
    use std::sync::Arc;

    #[cfg(any(feature = "postgres", feature = "mysql"))]
    #[test]
    fn a_change_in_the_live_requirement_starts_a_new_session() {
        use super::{session, Mutex, Session};
        static CELL: Mutex<Option<Session<(), ()>>> = Mutex::new(None);
        session(&CELL, "db", false).as_mut().unwrap().conn = Some(());
        assert!(session(&CELL, "db", false).as_ref().unwrap().conn.is_some());
        assert!(session(&CELL, "db", true).as_ref().unwrap().conn.is_none());
    }

    #[test]
    fn a_warm_project_tracks_the_build_mode_and_never_keeps_an_override() {
        let root = std::env::temp_dir().join(format!("reylo-build-mode-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".env"), "DATABASE_URL=postgres://u@dev/app\nSQLX_OFFLINE=true\nREYLO_OFFLINE=1\n").unwrap();
        let locate = |given: Option<&str>, pairs: &[(&str, &str)]| {
            super::locate(&super::project_in(false, &root, &root, pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())?, given)
        };
        // An env file supplies the URL, never the switches. The same process may switch modes
        // repeatedly within the URL's lifetime, including between the two sources of a warning.
        let dev = Some("postgres://u@dev/app");
        assert_eq!(locate(None, &[]).unwrap().url.as_deref(), dev);
        let forced = [("SQLX_OFFLINE", "true")];
        let offline = locate(None, &forced).unwrap();
        assert_eq!(offline.url, None);
        assert!(offline.source.contains("SQLX_OFFLINE"));
        let own = locate(None, &[("REYLO_OFFLINE", "1")]).unwrap();
        assert!(own.missing.contains("REYLO_OFFLINE"));
        assert_eq!(locate(None, &[]).unwrap().url.as_deref(), dev);
        let other = Some("postgres://u@ci/app");
        assert_eq!(locate(other, &forced).unwrap().url.as_deref(), other);
        let shadow = "postgres://u@ci/temporary";
        assert_eq!(locate(None, &[forced[0], ("REYLO_ANALYSIS_URL", shadow)]).unwrap().url.as_deref(), Some(shadow));
        assert_eq!(locate(None, &[]).unwrap().url.as_deref(), dev);
        // Two crates of one project in an editor's macro server, where a build script sets each its own.
        assert_eq!(locate(None, &[("DATABASE_URL", "postgres://u@crate/app")]).unwrap().url.as_deref(), Some("postgres://u@crate/app"));
        assert_eq!(locate(None, &[]).unwrap().url.as_deref(), dev);
        let live = ("REYLO_REQUIRE_LIVE", "1");
        let online = locate(None, &[live, forced[0], ("REYLO_OFFLINE", "false")]).unwrap();
        assert!(online.require_live);
        assert_eq!(online.url.as_deref(), dev);
        assert!(!locate(None, &[]).unwrap().require_live);
        // A missing variable makes resolving direct_url fail, but cannot prevent offline builds.
        std::fs::write(root.join(".reylo.yaml"), "direct_url: ${UNSET_TEST_URL}\n").unwrap();
        assert_eq!(locate(None, &forced).unwrap().url, None);
        // Neither a warm entry nor a URL error may mask a conflict or an invalid live setting.
        for name in super::OFFLINE {
            let both = [(name, "1"), live];
            assert!(locate(None, &both).err().unwrap().contains(&format!("REYLO_REQUIRE_LIVE=1 conflicts with {name}")));
            assert_eq!(locate(other, &both).unwrap().url.as_deref(), other);
            assert_eq!(locate(None, &[both[0], live, ("REYLO_ANALYSIS_URL", shadow)]).unwrap().url.as_deref(), Some(shadow));
        }
        assert_eq!(locate(None, &[forced[0], ("REYLO_REQUIRE_LIVE", "true")]).err().unwrap(), "REYLO_REQUIRE_LIVE must be 0 or 1.");
        assert!(locate(None, &[]).err().unwrap().contains("UNSET_TEST_URL"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_project_is_kept_until_what_decided_it_changes() {
        let repo = std::env::temp_dir().join(format!("reylo-build-kept-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        let krate = repo.join("app");
        let folder = krate.join("src/reports");
        std::fs::create_dir_all(&folder).unwrap();
        let repo = repo.canonicalize().unwrap();
        let (krate, folder) = (repo.join("app"), repo.join("app/src/reports"));
        let write = |path: &str, text: &str| {
            let path = repo.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("app/Cargo.toml", "");
        write(".reylo.yaml", "direct_url: ${DATABASE_URL}\n");
        write(".env", "DATABASE_URL=postgres://u@repo/app\n");
        // The repository is the last directory looked in, whatever the machine has above it.
        let home = repo.parent().unwrap().to_string_lossy().into_owned();
        let find = |code: bool, more: &[(&str, &str)]| {
            let env = more.iter().chain([&(if cfg!(windows) { "USERPROFILE" } else { "HOME" }, home.as_str())]).map(|(k, v)| (k.to_string(), v.to_string())).collect();
            super::project_in(code, &folder, &krate, env)
        };
        for code in [true, false] {
            let mut last = find(code, &[]).unwrap();
            let mut is = |step: &str, more: &[(&str, &str)], url: &str| {
                let project = find(code, more).unwrap_or_else(|e| panic!("{step}: {e}"));
                assert!(!Arc::ptr_eq(&project, &last), "{step}, {code}: kept");
                assert_eq!(super::locate(&project, None).unwrap().url.as_deref(), Some(url), "{step}, {code}");
                last = find(code, more).unwrap();
                assert!(Arc::ptr_eq(&project, &last), "{step}, {code}: not kept");
            };
            is("a variable set", &[("REYLO_ANALYSIS_URL", "postgres://u@shadow/app")], "postgres://u@shadow/app");
            is("and unset", &[], "postgres://u@repo/app");
            write(".env", "DATABASE_URL=postgres://u@other/app\n");
            is("an env file edited", &[], "postgres://u@other/app");
            write(".env.new", "DATABASE_URL=postgres://u@ether/app\n");
            std::fs::rename(repo.join(".env.new"), repo.join(".env")).unwrap();
            is("another of its length in its place", &[], "postgres://u@ether/app");
            write(".env.local", "DATABASE_URL=postgres://u@local/app\nSERVER=local\n");
            is("an env file that was missing", &[], "postgres://u@local/app");
            write(".reylo.yaml", "direct_url: postgres://u@written/app\n");
            is("the project file edited", &[], "postgres://u@written/app");
            write("named.yaml", "direct_url: postgres://u@named/app\n");
            let named = [("REYLO_CONFIG", "../named.yaml")];
            is("another project file named", &named, "postgres://u@named/app");
            write("named.yaml", "direct_url: ${NAMED}\n");
            let set = |value| [named[0], ("NAMED", value)];
            is("and edited", &set("postgres://u@one/app"), "postgres://u@one/app");
            is("a variable it names", &set("postgres://u@two/app"), "postgres://u@two/app");
            write("named.yaml", "direct_url: ${UNSET_TEST_URL:-postgres://u@${SERVER}/${NAMED}}\n");
            is("a fallback that reads an env file too", &set("one"), "postgres://u@local/one");
            is("and a variable in it", &set("two"), "postgres://u@local/two");
            write("app/.env", "DATABASE_URL=postgres://u@crate/app\n");
            write("app/reylo/schema.sql", "");
            is("a nearer project, by its schema", &[], "postgres://u@crate/app");
            write("app/src/reports/.env", "DATABASE_URL=postgres://u@package/app\n");
            write("app/src/reports/reylo/schema.sql", "");
            is("a schema in no package", &[], "postgres://u@crate/app");
            write("app/src/reports/package.json", "{}");
            is("which a manifest makes one", &[], "postgres://u@package/app");
            write("app/src/reports/.reylo.yaml", "direct_url: postgres://u@folder/app\n");
            is("a nearer one, by its project file", &[], "postgres://u@folder/app");
            // A refusal is not kept, so its repair is seen.
            write("app/src/reports/.reylo.yaml", "direct_url: [\n");
            assert!(find(code, &[]).is_err());
            std::fs::remove_file(folder.join(".reylo.yaml")).unwrap();
            is("a refusal repaired", &[], "postgres://u@package/app");
            std::fs::remove_file(folder.join("package.json")).unwrap();
            is("the nearest removed", &[], "postgres://u@crate/app");
            std::fs::remove_dir_all(folder.join("reylo")).unwrap();
            std::fs::remove_dir_all(krate.join("reylo")).unwrap();
            is("and the next", &[], "postgres://u@written/app");
            std::fs::remove_file(repo.join(".env.local")).unwrap();
            write(".env", "DATABASE_URL=postgres://u@repo/app\n");
            write(".reylo.yaml", "direct_url: ${DATABASE_URL}\n");
            is("everything as it was", &[], "postgres://u@repo/app");
        }
        std::fs::remove_dir_all(&repo).unwrap();
    }

    #[test]
    fn an_entry_with_an_error_no_analysis_is_kept_with_is_read_as_none() {
        let file = std::env::temp_dir().join(format!("reylo-build-kept-{}.json", std::process::id()));
        let read = |code: &str, message: &str| {
            std::fs::write(&file, json!({"version": ENTRY_VERSION, "dialect": "mysql", "schema": "a", "at": 1, "analysis": {"diagnostics": [{"message": message, "start": 0, "length": 1, "code": 6, "server_code": code}]}}).to_string()).unwrap();
            read_entry(&file).is_some()
        };
        assert!(read("1054", "Unknown column 'x' in 'field list' (ER_BAD_FIELD_ERROR)"));
        // A deadlock, a Vitess shard with no tablet, a privilege, kept by an older build.
        assert!(!read("1213", "Deadlock found when trying to get lock; try restarting transaction (ER_LOCK_DEADLOCK)"));
        assert!(!read("1105", "target: shop.0.primary: no healthy tablet available for 'keyspace:\"shop\" shard:\"0\" tablet_type:PRIMARY'"));
        assert!(!read("1142", "SELECT command denied to user 'app'@'%' for table 'users' (ER_TABLEACCESS_DENIED_ERROR)"));
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn an_unreachable_server_builds_from_its_own_entry_alone() {
        let queries = std::env::temp_dir().join(format!("reylo-build-offline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&queries);
        std::fs::create_dir_all(&queries).unwrap();
        let write = |server: &str, at: u64| std::fs::write(queries.join(format!("s-{}.json", &sha256(server)[..16])), json!({"version": ENTRY_VERSION, "dialect": "postgres", "schema": "a", "at": at, "analysis": {"of": server, "diagnostics": []}}).to_string()).unwrap();
        assert_eq!(offline_entry(&queries, "s", "db.internal:5432/shop", false), Err("has no analysis of this statement, so build once where the database can be reached"));
        write("other.internal:5432/shop", 2);
        // Another server's entry answers a database that is a file, and never a server the URL names.
        assert!(offline_entry(&queries, "s", "db.internal:5432/shop", false).is_err_and(|next| next.starts_with("has this statement's analysis from another database only, ")));
        assert_eq!(offline_entry(&queries, "s", "/app/dev.db", true).unwrap()["analysis"]["of"], "other.internal:5432/shop");
        // Its own entry, though another's is newer.
        write("db.internal:5432/shop", 1);
        assert_eq!(offline_entry(&queries, "s", "db.internal:5432/shop", false).unwrap()["analysis"]["of"], "db.internal:5432/shop");
        assert_eq!(newest_entry(&queries, "s").unwrap()["analysis"]["of"], "other.internal:5432/shop");
        std::fs::remove_dir_all(&queries).unwrap();
    }

    #[test]
    #[cfg(all(feature = "postgres", feature = "sqlite"))]
    fn a_build_with_no_url_reads_the_first_database_that_types_the_statement() {
        let queries = std::env::temp_dir().join(format!("reylo-build-dialects-{}", std::process::id()));
        std::fs::create_dir_all(&queries).unwrap();
        let sql = "select id from users";
        let write = |dialect: super::Dialect, diagnostics: serde_json::Value| std::fs::write(queries.join(format!("{}-a.json", super::statement_key(dialect, sql).unwrap())), json!({"version": ENTRY_VERSION, "dialect": dialect.name(), "schema": "a", "at": 1, "analysis": {"diagnostics": diagnostics}}).to_string()).unwrap();
        let answers = || super::offline_any_dialect(&queries, sql).unwrap().0;
        write(super::Dialect::Postgres, json!([{"message": "no", "start": 0, "length": 1, "code": 6}]));
        assert!(answers() == super::Dialect::Postgres);
        write(super::Dialect::Sqlite, json!([]));
        assert!(answers() == super::Dialect::Sqlite);
        write(super::Dialect::Postgres, json!([]));
        assert!(answers() == super::Dialect::Postgres);
        std::fs::remove_dir_all(&queries).unwrap();
    }

    #[test]
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    fn an_entry_is_named_by_the_parameters_that_choose_the_database() {
        // The loader names its entries by the same cases (tests/analyze.test.ts).
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("entry-name-cases.json")).unwrap();
        for case in cases {
            let url = case["url"].as_str().unwrap();
            assert_eq!(super::server(url), case["server"].as_str().unwrap(), "{}", case["case"]);
        }
    }

    #[test]
    #[cfg(any(feature = "postgres", feature = "mysql"))]
    fn urls_named_alike_reach_one_database_as_the_engine_reads_them() {
        // A name two cases share is one database to the engine, so that a build that cannot reach it
        // never reads another database's entry; and no variable of the environment moves where a URL
        // reaches, since a name holds none of them.
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!("entry-name-cases.json")).unwrap();
        let every = |name: &str| match name {
            "PGHOST" => Some("elsewhere".to_string()),
            "PGPORT" => Some("7777".to_string()),
            "PGUSER" => Some("ci".to_string()),
            "PGPASSWORD" => Some("secret".to_string()),
            "PGDATABASE" => Some("other".to_string()),
            "PGOPTIONS" => Some("-c search_path=other".to_string()),
            "PGSSLMODE" => Some("require".to_string()),
            _ => None,
        };
        let none = |_: &str| None;
        let mut reached: Vec<(String, String, String)> = Vec::new();
        for case in &cases {
            let url = case["url"].as_str().unwrap();
            let target = |env: &dyn Fn(&str) -> Option<String>| match super::Dialect::of(url) {
                #[cfg(feature = "postgres")]
                Ok(super::Dialect::Postgres) => Some(reylo_engine::postgres::target(url, env)),
                #[cfg(feature = "mysql")]
                Ok(super::Dialect::Mysql) => Some(reylo_engine::mysql::target(url)),
                _ => None,
            };
            let Some(Ok(bare)) = target(&none) else { continue };
            assert_eq!(target(&every), Some(Ok(bare.clone())), "{}: the PG variables moved where it reaches", case["case"]);
            let name = super::server(url);
            for (other, reaches, said) in &reached {
                if *other == name {
                    assert_eq!(*reaches, bare, "{} and {} share the name {name}", case["case"], said);
                }
            }
            reached.push((name, bare, case["case"].to_string()));
        }
    }

    #[test]
    fn a_build_from_the_cache_says_so_in_the_loaders_words() {
        assert_eq!(utc_day(0), "1970-01-01");
        assert_eq!(utc_day(951_782_400_000), "2000-02-29");
        assert_eq!(utc_day(1_779_148_799_999), "2026-05-18");
        let entry = json!({"at": 1_779_148_799_999u64, "analysis": {}});
        assert_eq!(unverified_line("no database URL is set", "reylo/.cache", &entry), "reylo: no database URL is set; building from reylo/.cache/, analyzed 2026-05-18");
        assert_eq!(unverified_line("no database URL is set", "reylo/.cache", &json!({"analysis": {}})), "reylo: no database URL is set; building from reylo/.cache/");
        // Where, never the credentials.
        assert_eq!(place("postgres://app:secret@db.internal:5432/shop?sslmode=require"), "db.internal:5432/shop");
        assert_eq!(place("mysql://root@127.0.0.1:3306"), "127.0.0.1:3306");
        assert_eq!(place("postgres:///shop?host=/var/run/postgresql"), "/var/run/postgresql/shop");
        assert_eq!(place("postgres:///shop"), "localhost/shop");
        // A database `?dbname=` names, over the path's, and a host decoded.
        assert_eq!(place("postgres://app@db.internal/?dbname=shop"), "db.internal/shop");
        assert_eq!(place("postgres://app@db.internal/other?dbname=shop"), "db.internal/shop");
        assert_eq!(place("postgres:///shop?host=%2Fvar%2Frun%2Fpostgresql"), "/var/run/postgresql/shop");
        assert_eq!(place("postgres://app@localhost:5432/shop?host=db.internal&port=6543"), "db.internal:6543/shop");
        assert_eq!(place("postgres://app@localhost:5433/shop?host=db.internal"), "db.internal:5433/shop");
    }

    /// The same as the loader's test of it (`tests/analyze.test.ts`): the session read the fingerprint
    /// before the migration, and still trusts it when it analyzes the next statement.
    #[cfg(feature = "postgres")]
    #[test]
    fn an_analysis_made_after_a_migration_is_written_under_the_migrated_schemas_fingerprint() {
        let Ok(server) = std::env::var("REYLO_TEST_PG") else { return };
        let name = format!("reylo_build_migrated_{}", std::process::id());
        let url = format!("{}/{name}", server.rsplit_once('/').unwrap().0);
        let run = |url: &str, sql: &str| {
            super::runtime().unwrap().block_on(async {
                let (client, connection) = tokio_postgres::connect(url, tokio_postgres::NoTls).await.unwrap();
                tokio::spawn(connection);
                client.batch_execute(sql).await.unwrap();
            })
        };
        run(&server, &format!("drop database if exists {name} with (force)"));
        run(&server, &format!("create database {name}"));
        run(&url, "create table u (b int); create table t (a int)");
        let dir = std::env::temp_dir().join(&name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".reylo.yaml"), format!("direct_url: {url}\n")).unwrap();
        super::analyze(&dir, "select b from u").unwrap();
        run(&url, "alter table t alter a set not null");
        let (_, analysis) = super::analyze(&dir, "select a from t").unwrap();
        assert_eq!((analysis["columns"][0]["name"].as_str(), analysis["columns"][0]["nullable"].as_bool()), (Some("a"), None));
        let mut labels: Vec<String> = std::fs::read_dir(dir.join("reylo/.cache/queries")).unwrap().map(|e| serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(e.unwrap().path()).unwrap()).unwrap()["schema"].as_str().unwrap().to_string()).collect();
        labels.dedup();
        assert_eq!(labels.len(), 2, "both entries are labelled with the fingerprint from before the migration");
        run(&server, &format!("drop database {name} with (force)"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The entries' schemas under a project's `reylo/.cache/`.
    #[cfg(any(feature = "mysql", feature = "sqlite"))]
    fn labels(dir: &std::path::Path) -> Vec<String> {
        let mut labels: Vec<String> = std::fs::read_dir(dir.join("reylo/.cache/queries")).unwrap().map(|e| serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(e.unwrap().path()).unwrap()).unwrap()["schema"].as_str().unwrap().to_string()).collect();
        labels.sort();
        labels.dedup();
        labels
    }

    /// The Postgres test's, on MySQL.
    #[cfg(feature = "mysql")]
    #[test]
    fn on_mysql_an_analysis_made_after_a_migration_is_written_under_the_migrated_schemas_fingerprint() {
        use mysql_async::prelude::Queryable;
        let Ok(server) = std::env::var("REYLO_TEST_MYSQL") else { return };
        let name = format!("reylo_build_migrated_mysql_{}", std::process::id());
        let url = format!("{}/{name}", server.trim_end_matches('/'));
        let run = |url: &str, sql: &str| {
            super::runtime().unwrap().block_on(async {
                let mut conn = mysql_async::Conn::new(mysql_async::Opts::from_url(url).unwrap()).await.unwrap();
                conn.query_drop(sql).await.unwrap();
                conn.disconnect().await.unwrap();
            })
        };
        run(&server, &format!("drop database if exists {name}"));
        run(&server, &format!("create database {name}"));
        run(&url, "create table u (b int)");
        run(&url, "create table t (a int)");
        let dir = std::env::temp_dir().join(&name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".reylo.yaml"), format!("direct_url: {url}\n")).unwrap();
        super::analyze(&dir, "select b from u").unwrap();
        run(&url, "alter table t modify a int not null");
        let (_, analysis) = super::analyze(&dir, "select a from t").unwrap();
        assert_eq!((analysis["columns"][0]["name"].as_str(), analysis["columns"][0]["nullable"].as_bool()), (Some("a"), None));
        assert_eq!(labels(&dir).len(), 2, "both entries are labelled with the fingerprint from before the migration");
        let sets: Option<(String, u64)> = super::runtime().unwrap().block_on(async {
            let mut session = super::MYSQL.lock().unwrap();
            let (conn, _) = session.as_mut().unwrap().conn.as_mut().unwrap();
            conn.query_first("show session status like 'Com_set_option'").await.unwrap()
        });
        assert_eq!(sets.unwrap().1, 2, "lock_wait_timeout and character_set_results, each once for the connection");
        // A variable a statement's prepare sets is gone with its session before the next is prepared.
        super::analyze(&dir, "select a from t where a in ((@reylo_build := 7), 3)").unwrap();
        let left: Option<Option<i64>> = super::runtime().unwrap().block_on(async {
            let mut session = super::MYSQL.lock().unwrap();
            let (conn, _) = session.as_mut().unwrap().conn.as_mut().unwrap();
            conn.query_first("select @reylo_build").await.unwrap()
        });
        assert_eq!(left, Some(None));
        run(&server, &format!("drop database {name}"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// On SQLite too, an analysis made after a migration is labelled with the migrated schema's
    /// fingerprint, as the engine reads it.
    #[cfg(feature = "sqlite")]
    #[test]
    fn on_sqlite_an_analysis_made_after_a_migration_is_written_under_the_migrated_schemas_fingerprint() {
        let dir = std::env::temp_dir().join(format!("reylo-build-migrated-sqlite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("app.db");
        let db = rusqlite::Connection::open(&file).unwrap();
        db.execute_batch("create table u (b int); create table t (a int)").unwrap();
        std::fs::write(dir.join(".reylo.yaml"), "direct_url: file:./app.db\n").unwrap();
        super::analyze(&dir, "select b from u").unwrap();
        db.execute_batch("create table t2 (a int not null); drop table t; alter table t2 rename to t").unwrap();
        let (_, analysis) = super::analyze(&dir, "select a from t").unwrap();
        assert_eq!((analysis["columns"][0]["name"].as_str(), analysis["columns"][0]["nullable"].as_bool()), (Some("a"), None));
        let now = reylo_engine::sqlite::schema(&db).unwrap().fingerprint;
        assert_eq!(labels(&dir).len(), 2);
        assert!(labels(&dir).contains(&now), "the second entry is labelled with the migrated schema's fingerprint");
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A SQLite project with a session and a clock of its own.
    #[cfg(feature = "sqlite")]
    struct OnSqlite {
        file: std::path::PathBuf,
        located: super::Located,
        session: super::Session<super::Sqlite, reylo_engine::clients::rusqlite::Describe>,
        now: std::time::SystemTime,
        /// Whether `now` is long after every change to the file, rather than before them.
        settled: bool,
    }

    #[cfg(feature = "sqlite")]
    impl OnSqlite {
        fn new(name: &str, require_live: bool, settled: bool) -> OnSqlite {
            let dir = std::env::temp_dir().join(format!("reylo-build-sqlite-{name}-{require_live}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".reylo.yaml"), "direct_url: file:./app.db\n").unwrap();
            let env = require_live.then(|| ("REYLO_REQUIRE_LIVE".to_string(), "1".to_string())).into_iter().collect();
            let located = super::locate(&super::project_in(false, &dir, &dir, env).unwrap(), None).unwrap();
            assert_eq!(located.require_live, require_live);
            let target = reylo_engine::project::sqlite_target(located.url.as_ref().unwrap(), &located.root).unwrap();
            let session = super::Session { url: target, require_live, conn: None, schema: None, answers: super::AnswerCache::default() };
            OnSqlite { file: dir.join("app.db"), located, session, now: std::time::SystemTime::now() + super::Duration::from_secs(if settled { 60 } else { 0 }), settled }
        }

        fn ask(&mut self, sql: &str) -> Result<serde_json::Value, super::Unanalyzed> {
            super::sqlite(&self.located, &self.located.cache.join("queries"), self.located.url.as_ref().unwrap(), sql, &mut self.session, self.now)
        }

        /// The type of the statement's one column, and whether it may be null.
        fn column(&mut self, sql: &str) -> (String, bool) {
            let analysis = self.ask(sql).unwrap();
            let column = &analysis["columns"][0];
            (column["type"]["label"].as_str().unwrap().to_string(), column["nullable"].as_bool() == Some(true))
        }

        /// Dates `file` an hour ago, as fixtures restored with one date for all are. Where `now` is
        /// long after, returns once the clock the file's change time is read from has moved on, as
        /// it has by then.
        fn date(&self, file: &std::path::Path) {
            std::fs::File::options().write(true).open(file).unwrap().set_modified(self.now - super::Duration::from_secs(3600)).unwrap();
            #[cfg(unix)]
            if self.settled {
                use std::os::unix::fs::MetadataExt;
                let changed = |file: &std::path::Path| std::fs::metadata(file).map(|m| (m.ctime(), m.ctime_nsec())).unwrap();
                let probe = file.with_file_name("probe");
                while std::fs::write(&probe, "").is_ok_and(|()| changed(&probe) == changed(file)) {}
            }
        }

        /// The one entry of the cache, given the schema `fingerprint`.
        fn relabel(&mut self, fingerprint: &str) {
            let mut entries: Vec<_> = std::fs::read_dir(self.located.cache.join("queries")).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
            let entry = entries.pop().unwrap();
            assert!(entries.is_empty());
            let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&entry).unwrap()).unwrap();
            json["schema"] = fingerprint.into();
            std::fs::write(entry, json.to_string()).unwrap();
        }

        fn label(&self) -> String {
            labels(self.file.parent().unwrap()).into_iter().next().unwrap()
        }
    }

    #[cfg(feature = "sqlite")]
    impl Drop for OnSqlite {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.file.parent().unwrap());
        }
    }

    #[cfg(feature = "sqlite")]
    fn database(file: &std::path::Path, ddl: &str) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(file).unwrap();
        db.execute_batch(&format!("pragma journal_mode = wal; {ddl}")).unwrap();
        db
    }

    /// A SQLite statement the cache answers reads no schema while the file stands as it did when its
    /// schema was read, for as long as a server's schema is trusted. The session and the entry are
    /// given a fingerprint no file has, which only a statement that reads no schema keeps.
    #[cfg(all(feature = "sqlite", unix))]
    #[test]
    fn on_sqlite_a_cached_statement_reads_no_schema_while_the_file_stands() {
        for require_live in [false, true] {
            let mut on = OnSqlite::new("stands", require_live, true);
            let app = database(&on.file, "create table t (a integer not null) strict");
            let sql = "select a from t";
            assert_eq!(on.column(sql), ("INTEGER".into(), false));
            let real = on.label();
            let pretend = |on: &mut OnSqlite| {
                on.relabel("pretend");
                let (schema, _) = on.session.schema.as_mut().unwrap();
                schema.as_mut().unwrap().fingerprint = "pretend".into();
                on.column(sql);
                on.label()
            };
            assert_eq!(pretend(&mut on), "pretend");
            on.now += super::SCHEMA_TTL;
            assert_eq!(pretend(&mut on), real, "the schema is read again after a while");
            // Rows an app writes to its log leave the schema as it was.
            assert_eq!(pretend(&mut on), "pretend");
            app.execute_batch("insert into t values (1)").unwrap();
            assert_eq!(pretend(&mut on), "pretend");
            app.close().unwrap();
            // No statement leaves the file held: only its one connection may take it out of WAL mode.
            let mode: String = rusqlite::Connection::open(&on.file).unwrap().query_row("pragma journal_mode = delete", [], |row| row.get(0)).unwrap();
            assert_eq!(mode, "delete");
        }
    }

    /// The same statement, asked for again at once, is typed from the database as it is then:
    /// another file in its place, whose size, date and schema count are the same, a table made
    /// again by a writer whose commits are in its log alone, or a file that is no database any
    /// more. Where the file has only just changed, one put in its place may have its every time, so
    /// none stands.
    #[cfg(feature = "sqlite")]
    #[test]
    fn on_sqlite_a_cached_statement_is_typed_from_the_database_as_it_is() {
        for (require_live, settled) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut on = OnSqlite::new("replaced", require_live, settled);
            let sql = "select a from t";
            let integer = "create table t (a integer not null) strict";
            let text = "create table t (a text) strict";
            let warm = |on: &mut OnSqlite| {
                let _ = std::fs::remove_file(&on.file);
                database(&on.file, integer).close().unwrap();
                on.date(&on.file);
                for _ in 0..2 {
                    assert_eq!(on.column(sql), ("INTEGER".into(), false));
                }
                assert_eq!(on.session.conn.is_some(), cfg!(unix) && settled);
            };
            let next = on.file.with_file_name("next.db");
            let count = |file: &std::path::Path| reylo_engine::sqlite::schema(&rusqlite::Connection::open(file).unwrap()).unwrap().stamp;
            for replaced in ["made again", "renamed over", "copied over"] {
                let _ = std::fs::remove_file(&next);
                database(&next, text).close().unwrap();
                warm(&mut on);
                assert_eq!(count(&next), count(&on.file));
                on.date(&on.file);
                assert_eq!(on.column(sql), ("INTEGER".into(), false));
                on.date(&next);
                let before = std::fs::metadata(&on.file).unwrap();
                match replaced {
                    "renamed over" => std::fs::rename(&next, &on.file).unwrap(),
                    _ => {
                        if replaced == "made again" {
                            std::fs::remove_file(&on.file).unwrap();
                        }
                        std::fs::copy(&next, &on.file).unwrap();
                        on.date(&on.file);
                    }
                }
                let after = std::fs::metadata(&on.file).unwrap();
                assert_eq!((before.len(), before.modified().unwrap()), (after.len(), after.modified().unwrap()));
                assert_eq!(on.column(sql), ("TEXT".into(), true));
            }
            warm(&mut on);
            let app = database(&on.file, "pragma wal_autocheckpoint = 0; create table other (b)");
            for _ in 0..2 {
                assert_eq!(on.column(sql), ("INTEGER".into(), false));
            }
            let bytes = std::fs::read(&on.file).unwrap();
            app.execute_batch("drop table t; create table t (a text) strict").unwrap();
            assert_eq!(std::fs::read(&on.file).unwrap(), bytes, "the change is in the log alone");
            assert_eq!(on.column(sql), ("TEXT".into(), true));
            // What the engine learned of the table as it was is not read for a statement of the new one.
            app.execute_batch("drop table t; create table t (b integer not null) strict").unwrap();
            assert_eq!(on.column("select b from t"), ("INTEGER".into(), false));
            assert!(!on.ask(sql).unwrap()["diagnostics"].as_array().unwrap().is_empty());
            app.close().unwrap();
            // The log of a file named through a link is beside the file, and none is ever beside the link.
            #[cfg(unix)]
            {
                let data = on.file.with_file_name("data.db");
                std::fs::remove_file(&on.file).unwrap();
                std::os::unix::fs::symlink(&data, &on.file).unwrap();
                let app = database(&data, &format!("pragma wal_autocheckpoint = 0; {integer}"));
                for _ in 0..2 {
                    assert_eq!(on.column(sql), ("INTEGER".into(), false));
                }
                assert_eq!(on.session.conn.is_some(), settled);
                app.execute_batch("drop table t; create table t (a text) strict").unwrap();
                assert!(!on.file.with_extension("db-wal").exists());
                assert_eq!(on.column(sql), ("TEXT".into(), true));
            }
            warm(&mut on);
            std::fs::write(&on.file, "not a database: ".repeat(512)).unwrap();
            assert!(on.ask(sql).is_err());
        }
    }

    /// Each case of the command line's lock refusals that holds the lock under its old name, which
    /// this prints as `reylo migrate` does.
    #[test]
    fn the_lock_under_its_old_name_is_refused_as_reylo_migrate_refuses_it() {
        let cases = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../engine/migrate/tests/lock-refusal-cases.json")).expect("the shared cases");
        let cases: serde_json::Value = serde_json::from_str(&cases).expect("valid cases");
        let dir = |c: &serde_json::Value| c["dir"].as_str().unwrap_or("reylo").to_string();
        let old: Vec<&serde_json::Value> = cases["cases"].as_array().expect("its cases").iter().filter(|c| c["files"].get(format!("{}/reylo-lock.yaml", dir(c))).is_some()).collect();
        assert_eq!(old.len(), 3, "the old name alone, beside the lock, and in a directory a shell splits");
        for (k, case) in old.into_iter().enumerate() {
            let root = std::env::temp_dir().join(format!("reylo-build-old-lock-{}-{k}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for (path, text) in case["files"].as_object().expect("its files") {
                let path = root.join(path);
                std::fs::create_dir_all(path.parent().expect("a directory")).unwrap();
                std::fs::write(path, text.as_str().expect("a file's text")).unwrap();
            }
            // On Windows a command's line, four spaces in, quotes a word in double quotes, as `shell_word` does.
            let line = |l: &str| if cfg!(windows) && l.starts_with("    ") { l.replace('\'', "\"") } else { l.to_string() };
            let refusal: Vec<String> = case["refusal"].as_array().expect("its refusal").iter().map(|l| line(l.as_str().expect("a line"))).collect();
            assert_eq!(old_lock(&root.join(dir(case)), &dir(case)), Some(refusal.join("\n")), "{}", case["why"]);
            std::fs::remove_dir_all(&root).unwrap();
        }
        let home = std::env::temp_dir().join(format!("reylo-build-no-old-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("reylo.lock"), "migrations:\n").unwrap();
        assert_eq!(old_lock(&home, "reylo"), None);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_statements_file_is_named_from_the_projects_root() {
        assert_eq!(source(Path::new("/app/a"), Path::new("/app/a/src/q.sql")), "src/q.sql");
        assert_eq!(source(Path::new("/app/a"), Path::new("/app/b/q.sql")), "../b/q.sql");
    }

    #[test]
    fn a_macro_names_a_project_file_to_cargo_only_where_it_writes_no_url() {
        let root = std::env::temp_dir().join(format!("reylo-build-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join(".reylo.yaml");
        std::fs::write(root.join(".env"), "LOOSE=true\n").unwrap();
        let settings = || super::code_project(&root, &root).ok().and_then(|project| project.settings.clone());
        assert_eq!(settings(), None);
        for (text, named) in [
            ("rust:\n  codecs:\n    dates: chrono\n", true),
            ("direct_url: ${DATABASE_URL}\nshadow_url: ${SHADOW_URL}\n", true),
            ("direct_url: postgres://u:p@h/db\n", false),
            ("direct_url: postgres://u:${PASSWORD}@h/db\n", false),
            ("direct_url: ${DATABASE_URL:-postgres://u:p@h/db}\n", false),
            ("direct_url: $(op read op://dev/url)\n", true),
            ("direct_url: $(pass show db)?sslmode=require\n", false),
            ("direct_url: Server=h;User Id=sa;Password=p\n", false),
            // Settings read from variables, and a link in a comment.
            ("# https://reylo.dev/docs/configuration\nallow_untyped_params: ${LOOSE}\nrust:\n  codecs:\n    dates: ${DATES:-jiff}\n", true),
            // A URL written anywhere else in the file.
            ("# direct_url: postgres://u:p@h/db\n", false),
            ("direct_url: ${DATABASE_URL} # mysql://u:p@h/db\n", false),
            ("generators:\n  docs: [tool, --url, 'Postgres://u:p@h/db']\n", false),
            ("migrate:\n  schema: $(clickhouse-client http://u:p@h:8123)\n", false),
            ("migrate:\n  schema: $(curl https://h/schema?token=t)\n", false),
            ("migrate:\n  schema: $(cat schema.sql)\n", true),
            ("direct_url: ${DATABASE_URL}\nshadow_url: postgres://u:p@h/db\n", false),
            ("url: postgres://u:p@h/db\n", false),
            ("direct_url: ${BUILD_DATABASE_URL:-${DATABASE_URL}}\n", true),
            ("direct_url: ${BUILD_DATABASE_URL:-${DATABASE_URL:-file:./dev.db}}\n", false),
            ("direct_url: ${USER}${PASSWORD}\n", false),
            // One that can't be read is an error of its own, and named to nothing.
            ("direct_url postgres://u:p@h/db\n", false),
        ] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(settings(), named.then(|| file.clone()), "{text}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A build and `reylo::migrate!()` read each key's variables as the command line does, from the
    /// environment, then the env files, and refuse a key they read that needs one nothing sets.
    #[test]
    fn the_project_s_files_and_what_the_migrations_leave_out_read_their_variables() {
        let root = std::env::temp_dir().join(format!("reylo-build-variables-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".env"), "REYLO_BUILD_TEST_DIR=db\nREYLO_BUILD_TEST_TABLE=audit_*\n").unwrap();
        std::fs::write(root.join(".reylo.yaml"), "dir: ${REYLO_BUILD_TEST_DIR}\nmigrate:\n  exclude:\n    tables: [${REYLO_BUILD_TEST_TABLE}]\nshadow_url: ${REYLO_BUILD_TEST_UNSET_SHADOW}\n").unwrap();
        // A build never reads `shadow_url`, so the variable it needs refuses nothing.
        assert_eq!(home(&root).unwrap(), (root.clone(), root.join("db")));
        assert_eq!(exclude(&root).unwrap().0, r#"{"tables":["audit_*"]}"#);
        std::fs::write(root.join(".env"), "").unwrap();
        assert_eq!(home(&root).unwrap_err(), ".reylo.yaml: \"dir\" names ${REYLO_BUILD_TEST_DIR}, which neither the environment nor .env.local nor .env sets.");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
