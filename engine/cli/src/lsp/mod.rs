//! `reylo lsp`: a language server for `.sql` files, over standard input and output.
//!
//! Syntax errors come from the dialect's tree on every edit. Once the text has been still for a moment, a file of one statement is analyzed on the project's database, as `reylo analyze` analyzes it, for its diagnostics and the types hover shows. A table's columns are read from the catalog, each type as its declaration writes it in the names a statement's hover uses ([`declared`]). Completion and go-to-definition read the statement's tokens, the database's columns and the `CREATE TABLE`s under the project's `reylo/` directory.
//!
//! Everything that can wait runs off the message loop: finding a project (its URL may run a command), analyzing a statement, and reading the schema. Analyses and schema reads have separate pools, each serving projects in turn.

pub(crate) mod reading;
mod schedule;

use crate::analyze::Session;
use reading::{catalog_key, created_tables, for_grammar, items, key, output_column, scopes, select_list, tokens, Class, Created, Lines, Named, Scopes, Source, SourceKind, Tok, RESERVED};
use reylo_engine::project::{self, Project};
use reylo_engine::Failure;
use reylo_engine_core::api::Analysis;
use reylo_engine_core::declared;
use reylo_engine_core::dialect::Dialect as Engine;
use reylo_engine_core::types::Type;
use reylo_migrate::db::Db;
use schedule::{Job, Pool, Turn};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use syntax::Dialect;

pub const USAGE: &str = "Usage: reylo lsp [--dialect postgres | mysql | sqlite | clickhouse | sqlserver]
                 [--allow-url-command]

Serves the language server for .sql files over standard input and output: syntax
errors, the database's own diagnostics, hover with inferred types, completion
from the schema and go-to-definition. Each file's project and database are found
as reylo analyze finds them, from the file's directory. --dialect reads files as
that dialect where no project names a database; those files get syntax errors
and completion from their own text. Opening a file runs nothing a project wrote:
--allow-url-command, in the editor's own settings, runs a $(command) in
direct_url.";

/// How long the text stays still before it is analyzed on the database.
const QUIET: Duration = Duration::from_millis(250);
/// How long a read of the schema is used before the next request reads it again.
const FRESH: Duration = Duration::from_secs(5);
/// How long after a failed connection the next one is tried.
const RETRY: Duration = Duration::from_secs(10);
/// How often a project's URL is read again while it fails or names nothing, since reading it may run a command.
const URL_RETRY: Duration = Duration::from_secs(60);
/// How long one connection, analysis or schema read may take.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How long the server waits for a lock an analysis needs, under [`TIMEOUT`], so that it gives up itself and no backend stays behind waiting after the connection is dropped.
const LOCK_WAIT_SECONDS: u32 = 5;
/// The most tokens a syntax error lists as what would have fit; a longer list says nothing useful.
const MAX_EXPECTED: usize = 6;
/// The most diagnostics a document shows of its syntax errors.
const MAX_ERRORS: usize = 200;
/// The largest message the server reads.
const MAX_MESSAGE: usize = 1 << 30;

pub fn run(args: &[String]) -> i32 {
    let (mut forced, mut allow_commands) = (None, false);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let value = match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return 0;
            }
            // Editors pass this to every server that speaks over standard input.
            "--stdio" => continue,
            "--allow-url-command" => {
                allow_commands = true;
                continue;
            }
            "--dialect" => rest.next().map(String::as_str),
            _ => match arg.strip_prefix("--dialect=") {
                Some(value) => Some(value),
                None => {
                    eprintln!("reylo lsp: unknown option {arg}\n\n{USAGE}");
                    return 2;
                }
            },
        };
        forced = match value.and_then(dialect_named) {
            Some(dialect) => Some(dialect),
            None => {
                let names: Vec<&str> = DIALECTS.iter().map(|(n, _)| *n).collect();
                eprintln!("reylo lsp: --dialect takes {}\n\n{USAGE}", names.join(", "));
                return 2;
            }
        };
    }
    let (events, inbox) = mpsc::channel();
    let from_client = events.clone();
    std::thread::spawn(move || {
        let mut input = BufReader::new(std::io::stdin().lock());
        while let Some(message) = read_message(&mut input) {
            if from_client.send(Event::Message(message)).is_err() {
                return;
            }
        }
        let _ = from_client.send(Event::Closed);
    });
    let (locate, locate_jobs) = mpsc::channel();
    // A session's connection driver must keep running even when the worker that opened
    // it is busy with a different project. Only the drivers run on the runtime's thread.
    let runtime = Arc::new(tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("a runtime"));
    let analyze = Pool::start(runtime.clone(), events.clone());
    let read = Pool::start(runtime, events.clone());
    let locator = Locator { events: events.clone(), forced, allow_commands, analyze: analyze.clone(), read: read.clone(), places: HashMap::new() };
    std::thread::spawn(move || locator.run(locate_jobs));
    let mut server = Server::new(locate, analyze, read);
    let code = server.serve(inbox);
    server.analyze.stop();
    server.read.stop();
    code
}

/// Each dialect by the name a project's URL and `--dialect` give it. `USAGE` and the VS Code extension's `reylo.dialect` setting list these names, which a test holds them to.
const DIALECTS: [(&str, Dialect); 5] = [("postgres", Dialect::Postgres), ("mysql", Dialect::Mysql), ("sqlite", Dialect::Sqlite), ("clickhouse", Dialect::ClickHouse), ("sqlserver", Dialect::SqlServer)];

fn dialect_named(name: &str) -> Option<Dialect> {
    DIALECTS.iter().find(|(n, _)| *n == name).map(|(_, d)| *d)
}

/// The engine's name for a dialect.
fn engine(dialect: Dialect) -> Engine {
    match dialect {
        Dialect::Postgres => Engine::Postgres,
        Dialect::Mysql => Engine::Mysql,
        Dialect::Sqlite => Engine::Sqlite,
        Dialect::ClickHouse => Engine::Clickhouse,
        Dialect::SqlServer => Engine::Sqlserver,
    }
}

/// One message of the protocol: `Content-Length` and any other headers, a blank line, then JSON. Text that isn't JSON comes back as `Err`; a stream that can't be framed ends the server.
fn read_message(input: &mut impl BufRead) -> Option<Result<Value, ()>> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let length = length.filter(|n| *n <= MAX_MESSAGE)?;
    let mut body = vec![0; length];
    input.read_exact(&mut body).ok()?;
    Some(serde_json::from_slice(&body).map_err(|_| ()))
}

fn send(message: &Value) {
    let body = message.to_string();
    let mut out = std::io::stdout().lock();
    let _ = write!(out, "Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = out.flush();
}

fn log(message: &str) {
    send(&json!({ "jsonrpc": "2.0", "method": "window/logMessage", "params": { "type": 3, "message": format!("reylo: {message}") } }));
}

/// The path of a `file:` URI, its percent escapes read.
fn path_of(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let raw = rest.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hex = rest.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(byte) = hex {
                bytes.push(byte);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let path = String::from_utf8(bytes).ok()?;
    // `file:///C:/x` is `C:/x` on Windows.
    let windows = path.as_bytes().get(2) == Some(&b':') && path.starts_with('/');
    Some(PathBuf::from(if cfg!(windows) && windows { &path[1..] } else { path.as_str() }))
}

fn uri_of(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from(if text.starts_with('/') { "file://" } else { "file:///" });
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~:".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A table of the database.
#[derive(Clone, PartialEq)]
struct Table {
    schema: String,
    /// Where its schema stands on the search path; none where a statement must name the schema.
    rank: Option<u32>,
    name: String,
    key: String,
    columns: Vec<Column>,
}

#[derive(Clone, PartialEq)]
struct Column {
    name: String,
    key: String,
    /// Its type as the catalog declares it, in the names a statement's hover writes types in.
    ty: String,
    nullable: bool,
}

/// A relative URL means something different under each root. Only the locator assigns
/// generations, before it registers the project with either worker.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct PlaceId {
    root: PathBuf,
    generation: u64,
}

/// One registration per root. A job queued across a registration must not run on
/// the replacement connection, nor may its answer update the replacement's state.
struct Places<T>(HashMap<PathBuf, (u64, T)>);

impl<T> Places<T> {
    fn new() -> Self {
        Self(HashMap::new())
    }

    fn insert(&mut self, id: PlaceId, value: T) {
        self.0.insert(id.root, (id.generation, value));
    }

    fn get(&self, id: &PlaceId) -> Option<&T> {
        let (generation, value) = self.0.get(&id.root)?;
        (*generation == id.generation).then_some(value)
    }

    fn get_mut(&mut self, id: &PlaceId) -> Option<&mut T> {
        let (generation, value) = self.0.get_mut(&id.root)?;
        (*generation == id.generation).then_some(value)
    }

    fn remove(&mut self, id: &PlaceId) -> Option<T> {
        // Registration replaces the whole root. The worker can reuse its connection
        // when the database is unchanged, but not results bearing the old generation.
        self.0.remove(&id.root).map(|(_, value)| value)
    }
}

/// What the locating thread is asked.
enum LocateJob {
    /// `failed`: its database just failed, so the URL may be worth reading again.
    Find { uri: String, dir: PathBuf, failed: bool, epoch: u64 },
    /// Read which tables the project's SQL files create.
    Files { place: PlaceId },
}

/// What the analysis pool is asked.
enum AnalyzeJob {
    Register { place: PlaceId, database: Option<(String, Engine)>, base: PathBuf, project: Option<Box<Project>> },
    /// `epoch`: which submission of the document this is, even if its text hasn't changed.
    Statement { uri: String, place: PlaceId, text: String, epoch: u64 },
}

/// What the schema pool is asked.
enum ReadJob {
    Register { place: PlaceId, dialect: Dialect, database: Option<(String, Engine)>, base: PathBuf },
    Schema { place: PlaceId },
}

/// What reaches the main thread.
enum Event {
    Message(Result<Value, ()>),
    Closed,
    Located { uri: String, dir: PathBuf, epoch: u64, place: PlaceId, dialect: Option<Dialect> },
    Analyzed { uri: String, place: PlaceId, epoch: u64, analysis: Option<Box<Analysis>>, found: Vec<Value> },
    Read { place: PlaceId, tables: Vec<Table>, reserved: Vec<String> },
    Created { place: PlaceId, created: Vec<(PathBuf, Created)> },
    /// A database failed. `lost`: not only a wait for a lock, so the URL may be worth reading again.
    Unavailable { place: PlaceId, why: String, lost: bool, statement: Option<(String, u64)> },
}

/// When the files a project's URL comes from last changed.
type Signature = Vec<(PathBuf, Option<SystemTime>)>;

fn signature(project: Option<&Project>) -> Signature {
    let files = project.into_iter().flat_map(|p| p.file.iter().chain(p.env_files()));
    files.map(|f| (f.clone(), std::fs::metadata(f).and_then(|m| m.modified()).ok())).collect()
}

/// What the locating thread knows of a project.
struct Located {
    generation: u64,
    signature: Signature,
    dialect: Option<Dialect>,
    home: PathBuf,
    url: Option<String>,
    read_at: Instant,
    /// The last problem logged, so that one that lasts is said once.
    said: Option<String>,
}

struct Locator {
    events: Sender<Event>,
    forced: Option<Dialect>,
    /// Whether the user, outside the project, allowed a `$(command)` in its `direct_url`.
    allow_commands: bool,
    analyze: Arc<Pool<AnalyzeJob>>,
    read: Arc<Pool<ReadJob>>,
    places: HashMap<PathBuf, Located>,
}

impl Locator {
    fn run(mut self, queue: Receiver<LocateJob>) {
        while let Ok(job) = queue.recv() {
            match job {
                LocateJob::Find { uri, dir, failed, epoch } => {
                    let (place, dialect) = self.locate(&dir, failed);
                    let _ = self.events.send(Event::Located { uri, dir, epoch, place, dialect });
                }
                LocateJob::Files { place } => {
                    let Some(known) = self.places.get(&place.root).filter(|p| p.generation == place.generation) else { continue };
                    let Some(dialect) = known.dialect else { continue };
                    let created = created_in(&known.home, dialect);
                    let _ = self.events.send(Event::Created { place, created });
                }
            }
        }
    }

    /// Read the URL, which may run a command, once a file it comes from has changed,
    /// and at most once per [`URL_RETRY`] while it fails or names nothing.
    fn locate(&mut self, dir: &Path, failed: bool) -> (PlaceId, Option<Dialect>) {
        let env: HashMap<String, String> = std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
        let resolved = Project::resolve(dir, env);
        let project = resolved.as_ref().ok();
        let key = project.map_or_else(|| dir.to_path_buf(), |p| p.root.clone());
        let now = signature(project);
        let known = self.places.get(&key);
        if let Some(k) = known.filter(|k| k.signature == now && !((failed || k.url.is_none()) && k.read_at.elapsed() >= URL_RETRY)) {
            return (PlaceId { root: key, generation: k.generation }, k.dialect);
        }
        let refused = || format!("{}: direct_url runs a command, which reylo lsp runs only with --allow-url-command, so its files get no database", key.display());
        let read = project.map(|p| if p.url_runs_command() && !self.allow_commands { Err(refused()) } else { p.analysis_url() });
        let home = project.map(Project::home);
        let problem = resolved.as_ref().err().cloned().or_else(|| read.as_ref().and_then(|r| r.as_ref().err().cloned())).or_else(|| home.as_ref().and_then(|h| h.as_ref().err().cloned()));
        let url = read.and_then(|r| r.ok().flatten()).map(|(url, _)| url).filter(|u| !u.is_empty());
        let named = url.as_deref().and_then(project::dialect_of);
        let home = home.and_then(Result::ok).unwrap_or_else(|| dir.join("reylo"));
        // The project's database decides; `--dialect` is for the file that has none.
        // A URL whose command wasn't run still says its dialect, where it opens with a scheme, and that's enough for syntax errors.
        let unrun = project.filter(|p| p.url_runs_command() && !self.allow_commands).and_then(|p| p.config.direct_url.as_deref()).and_then(project::dialect_of);
        let dialect = named.or(unrun).map(crate::scans::grammar).or(self.forced);
        let problem = problem.or_else(|| dialect.is_none().then(|| format!("{} names no database, so its files get no diagnostics: set DATABASE_URL, or pass --dialect", key.display())));
        if let Some(why) = problem.as_ref().filter(|why| known.and_then(|k| k.said.as_ref()) != Some(*why)) {
            log(why);
        }
        let changed = known.is_none_or(|k| k.url != url || k.dialect != dialect || k.home != home || k.signature != now);
        let generation = known.map_or(0, |k| k.generation + u64::from(changed));
        let place = PlaceId { root: key.clone(), generation };
        self.places.insert(key.clone(), Located { generation, signature: now, dialect, home, url: url.clone(), read_at: Instant::now(), said: problem });
        if let Some(dialect) = dialect.filter(|_| changed) {
            let database = url.zip(named);
            self.read.send(ReadJob::Register { place: place.clone(), dialect, database: database.clone(), base: key.clone() });
            self.analyze.send(AnalyzeJob::Register { place: place.clone(), database, base: key, project: resolved.ok().map(Box::new) });
        }
        (place, dialect)
    }
}

/// A project's analysis sessions.
struct AnalysisPlace {
    id: PlaceId,
    database: Option<(String, Engine)>,
    base: PathBuf,
    project: Option<Box<Project>>,
    /// One server session at the project's root. Only SQLite needs a session per package,
    /// since packages sharing one project can run different SQLite engines.
    sessions: HashMap<PathBuf, Opened>,
}

/// A package's session, and the statements reading what it has learned since it last forgot.
struct Opened {
    session: Session,
    group: Option<Group>,
    /// The newest place sent when a group's witness last moved, or the database gave none: a
    /// statement sent no later reads afresh, so that a server written to all the time costs one
    /// analysis more for each burst, and one that gives no witness is asked once.
    moved: u64,
}

impl Opened {
    /// Forgets what the session knew for the statement taken at `turn`, which starts a group where
    /// one sent after it and before it was taken can join and the database gives a witness. `Err`
    /// where the witness took too long.
    fn start(&mut self, runtime: &tokio::runtime::Runtime, turn: Turn) -> Result<(), tokio::time::error::Elapsed> {
        self.session.forget();
        self.group = None;
        if turn.newest > turn.sent && turn.sent > self.moved {
            match runtime.block_on(async { tokio::time::timeout(TIMEOUT, self.session.witness()).await })? {
                Some(witness) => self.group = Some(Group::new(turn, witness)),
                None => self.moved = turn.newest,
            }
        }
        Ok(())
    }
}

/// Statements that read what their session learned since the first of them forgot what it knew: the
/// first, then those sent before it was taken. Each was sent before anything the session now knows
/// was read, so none reads an answer older than its own text; one sent later, such as an edit made
/// since, starts a group of its own. What a statement asks that the group hasn't read is read as it
/// asks, after what the group read, so a change to the schema between the two could pair a column
/// the change made with a fact read before it, an answer no schema gave. A group so holds only while
/// the database's witness stands ([`Session::witness`]), read before the first statement reads
/// anything: where the one read after a statement's analysis is the same, nothing changed between,
/// and where it moved, the statement is analyzed again afresh. A database that gives no witness
/// keeps no group. A statement whose describe the group has read, the same text or one its
/// placeholders alone tell apart, takes none of its tables' locks until its plan, which waits for a
/// change under way as its own describe would; one whose diagnostics leave nothing to plan starts
/// a group of its own.
struct Group {
    /// The newest place sent when the first was taken ([`Turn::newest`]).
    closed: u64,
    /// The witness read before the first read anything.
    witness: String,
    /// The texts its statements' analyses described ([`Analysis::rewritten`]), each by its hash.
    described: HashSet<u64>,
}

impl Group {
    /// The group of the statement taken at `turn`, whose session's witness read `witness` before it
    /// read anything.
    fn new(turn: Turn, witness: String) -> Group {
        Group { closed: turn.newest, witness, described: HashSet::new() }
    }

    /// Whether a statement taken at `turn` joins `group`; if not, the group ends.
    fn join(group: &mut Option<Group>, turn: Turn) -> bool {
        if group.as_ref().is_some_and(|g| turn.sent <= g.closed) {
            return true;
        }
        *group = None;
        false
    }
}

/// A described text as a [`Group`] tells one from another.
fn hashed(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

struct Analyzer {
    events: Sender<Event>,
    place: Option<AnalysisPlace>,
}

impl Job for AnalyzeJob {
    type Worker = Analyzer;

    fn worker(events: Sender<Event>) -> Analyzer {
        Analyzer { events, place: None }
    }

    fn disconnect(worker: &mut Analyzer) {
        if let Some(place) = &mut worker.place {
            if !matches!(place.database, Some((_, Engine::Sqlite))) {
                place.sessions.clear();
            }
        }
    }

    fn root(&self) -> &Path {
        match self {
            Self::Register { place, .. } | Self::Statement { place, .. } => &place.root,
        }
    }

    fn document(&self) -> Option<&str> {
        match self {
            Self::Register { .. } => None,
            Self::Statement { uri, .. } => Some(uri),
        }
    }

    fn run(self, worker: &mut Analyzer, runtime: &tokio::runtime::Runtime, turn: Turn) {
        match self {
            Self::Register { place, database, base, project } => {
                let kept = worker.place.take().filter(|p| p.database == database);
                let mut sessions = kept.map(|p| p.sessions).unwrap_or_default();
                // No group runs across a registration.
                for opened in sessions.values_mut() {
                    opened.group = None;
                }
                worker.place = Some(AnalysisPlace { id: place, database, base, project, sessions });
            }
            Self::Statement { uri, place, text, epoch } => worker.analyze(runtime, uri, place, text, epoch, turn),
        }
    }
}

impl Analyzer {
    fn unavailable(&mut self, key: &PlaceId, uri: String, epoch: u64, why: String, keep_session: bool) {
        if let Some(place) = self.place.as_mut().filter(|p| &p.id == key) {
            if !keep_session {
                place.sessions.clear();
            }
        }
        let _ = self.events.send(Event::Unavailable { place: key.clone(), why, lost: !keep_session, statement: Some((uri, epoch)) });
    }

    /// Analyzes a file of one statement on its database.
    fn analyze(&mut self, runtime: &tokio::runtime::Runtime, uri: String, key: PlaceId, text: String, epoch: u64, turn: Turn) {
        let Some(place) = self.place.as_mut().filter(|p| p.id == key) else { return };
        let Some((url, name)) = place.database.clone() else { return };
        let app = if name == Engine::Sqlite {
            let env: HashMap<String, String> = std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
            path_of(&uri).and_then(|path| project::package_dir(path.parent()?, &env)).unwrap_or_else(|| place.base.clone())
        } else {
            place.base.clone()
        };
        if !place.sessions.contains_key(&app) {
            let opened = runtime.block_on(async { tokio::time::timeout(TIMEOUT, Session::open(name, &url, &place.base, &app)).await });
            match opened {
                Ok(Ok(mut session)) => match runtime.block_on(async { tokio::time::timeout(TIMEOUT, session.for_an_editor(LOCK_WAIT_SECONDS)).await }) {
                    Ok(Ok(())) => {
                        place.sessions.insert(app.clone(), Opened { session, group: None, moved: 0 });
                    }
                    Ok(Err(why)) => return self.unavailable(&key, uri, epoch, why, false),
                    Err(_) => return self.unavailable(&key, uri, epoch, format!("the database took more than {} seconds to set up a session", TIMEOUT.as_secs()), false),
                },
                Ok(Err(failure)) => return self.unavailable(&key, uri, epoch, failure.to_string(), false),
                Err(_) => return self.unavailable(&key, uri, epoch, format!("the database took more than {} seconds to connect", TIMEOUT.as_secs()), false),
            }
        }
        let opened = place.sessions.get_mut(&app).expect("opened above");
        let version = reylo_engine_core::types::DialectVersion { name: name.name().to_string(), version: opened.session.version().to_string() };
        // The schema may have changed since the last analysis, which an editor can't tell the session.
        let unanswered = || format!("the database took more than {} seconds to answer", TIMEOUT.as_secs());
        let mut joined = Group::join(&mut opened.group, turn);
        if !joined && opened.start(runtime, turn).is_err() {
            return self.unavailable(&key, uri, epoch, unanswered(), false);
        }
        let project = place.project.as_deref();
        let analyzed = |session: &mut Session| runtime.block_on(async { tokio::time::timeout(TIMEOUT, session.analyze(&text)).await });
        // Whether the group has yet to read the describe of the statement `result` analyzed, which
        // it now has.
        let unread = |group: &mut Option<Group>, result: &Result<Result<Analysis, Failure>, tokio::time::error::Elapsed>| match (result, group) {
            (Ok(Ok(analysis)), Some(group)) => group.described.insert(hashed(&analysis.rewritten.sql)),
            _ => true,
        };
        let result = analyzed(&mut opened.session);
        let repeated = !unread(&mut opened.group, &result);
        let mut outcome = read(runtime, &mut opened.session, &text, result, name, &version, project);
        // One whose describe the group had read, which nothing planned, starts a group of its own
        // ([`Group`]).
        if joined && repeated && matches!(outcome, Read::Found(_, _, Plan::Skipped)) {
            joined = false;
            if opened.start(runtime, turn).is_err() {
                return self.unavailable(&key, uri, epoch, unanswered(), false);
            }
            let result = analyzed(&mut opened.session);
            unread(&mut opened.group, &result);
            outcome = read(runtime, &mut opened.session, &text, result, name, &version, project);
        }
        // A statement that read what its group learned stands only where nothing changed while it
        // read, its plan's wait for its tables' locks included, so the witness is read after the
        // plan. A plan that gave up on a lock met a change under way, which the next analysis reads
        // once it ends, and one cut off part way leaves the session to be given up on.
        if joined && !matches!(outcome, Read::Unavailable(..)) {
            if let Read::Found(_, _, Plan::Failed(Failure::Locked(message))) = &outcome {
                let message = message.clone();
                opened.group = None;
                return self.unavailable(&key, uri, epoch, message, true);
            }
            if matches!(outcome, Read::Found(_, _, Plan::Cut)) {
                return self.unavailable(&key, uri, epoch, unanswered(), false);
            }
            let Ok(witness) = runtime.block_on(async { tokio::time::timeout(TIMEOUT, opened.session.witness()).await }) else {
                return self.unavailable(&key, uri, epoch, unanswered(), false);
            };
            if witness.is_none() || witness.as_deref() != opened.group.as_ref().map(|g| g.witness.as_str()) {
                opened.group = None;
                opened.moved = turn.newest;
                opened.session.forget();
                let result = analyzed(&mut opened.session);
                outcome = read(runtime, &mut opened.session, &text, result, name, &version, project);
            }
        }
        // What a statement that didn't finish reading read is left to no other statement.
        if !matches!(outcome, Read::Found(Some(_), _, Plan::Done | Plan::Skipped)) {
            opened.group = None;
        }
        match outcome {
            Read::Found(analysis, found, plan) => {
                // A plan cut off part way may leave its transaction open on the session, which is
                // given up on, as an analysis that runs out of time is.
                if matches!(plan, Plan::Cut) {
                    place.sessions.remove(&app);
                }
                let _ = self.events.send(Event::Analyzed { uri, place: key, epoch, analysis, found });
            }
            Read::Unavailable(why, keep_session) => self.unavailable(&key, uri, epoch, why, keep_session),
        }
    }
}

/// How a statement's plan ended ([`read`]).
enum Plan {
    /// It ran.
    Done,
    /// The statement's diagnostics left nothing to plan.
    Skipped,
    /// The database refused it, or a lock it waited for was given up on.
    Failed(Failure),
    /// It ran out of time part way.
    Cut,
}

/// What reading a statement on its session came to ([`read`]).
enum Read {
    /// Its analysis, where it has one, what it found, and how its plan ended.
    Found(Option<Box<Analysis>>, Vec<Value>, Plan),
    /// Why the database couldn't say, and whether the session stays.
    Unavailable(String, bool),
}

/// What the analysis of `text` on `session`, `result`, finds: its diagnostics and, where it has
/// none, a warning on each table it reads whole where an index could narrow the read. A plan that
/// fails or runs out of time says nothing.
fn read(runtime: &tokio::runtime::Runtime, session: &mut Session, text: &str, result: Result<Result<Analysis, Failure>, tokio::time::error::Elapsed>, name: Engine, version: &reylo_engine_core::types::DialectVersion, project: Option<&Project>) -> Read {
    let lines = Lines::new(text);
    match result {
        Ok(Ok(analysis)) => {
            let diagnostics = crate::analyze::descriptor(text, &analysis, version.clone(), name, project).diagnostics;
            let mut found: Vec<Value> = diagnostics.iter().map(|d| diagnostic(text, &lines, byte_of(text, d.start), byte_of(text, d.end), &d.message, d.code.as_deref())).collect();
            let mut plan = Plan::Skipped;
            if found.is_empty() {
                plan = Plan::Done;
                match runtime.block_on(async { tokio::time::timeout(TIMEOUT, session.scans(text, &analysis, &mut crate::analyze::Lease::default())).await }) {
                    Ok(Ok(planned)) => {
                        for finding in &planned.scans {
                            let (start, end) = crate::scans::located(crate::scans::grammar(name), text, finding);
                            let mut warning = diagnostic(text, &lines, start, end, &finding.message(name.title()), None);
                            warning["severity"] = json!(2);
                            found.push(warning);
                        }
                    }
                    Ok(Err(failure)) => plan = Plan::Failed(failure),
                    Err(_) => plan = Plan::Cut,
                }
            }
            Read::Found(Some(Box::new(analysis)), found, plan)
        }
        // A wait for another session's lock, given up on, says nothing of the statement: the
        // session stays, and the next analysis asks again.
        Ok(Err(Failure::Locked(message))) => Read::Unavailable(message, true),
        Ok(Err(Failure::Error(message))) => Read::Found(None, vec![diagnostic(text, &lines, 0, text.len(), &message, None)], Plan::Skipped),
        Ok(Err(failure)) => Read::Unavailable(failure.to_string(), false),
        Err(_) => Read::Unavailable(format!("the database took more than {} seconds to analyze a statement", TIMEOUT.as_secs()), false),
    }
}

/// A project's schema connection.
struct ReadPlace {
    id: PlaceId,
    dialect: Dialect,
    database: Option<(String, Engine)>,
    base: PathBuf,
    /// A connection kept between reads. A SQLite file is opened for each, so that nothing holds it.
    db: Option<Db>,
    /// A SQLite file, read as an analysis reads it.
    file: Option<reylo_engine::sqlite::ReadableFile>,
}

struct Reader {
    events: Sender<Event>,
    place: Option<ReadPlace>,
}

impl Job for ReadJob {
    type Worker = Reader;

    fn worker(events: Sender<Event>) -> Reader {
        Reader { events, place: None }
    }

    fn disconnect(worker: &mut Reader) {
        if let Some(place) = &mut worker.place {
            place.db = None;
        }
    }

    fn root(&self) -> &Path {
        match self {
            Self::Register { place, .. } | Self::Schema { place } => &place.root,
        }
    }

    fn run(self, worker: &mut Reader, runtime: &tokio::runtime::Runtime, _: Turn) {
        match self {
            Self::Register { place, dialect, database, base } => {
                let db = worker.place.take().filter(|p| p.database == database).and_then(|p| p.db);
                let file = database.as_ref().filter(|(_, name)| *name == Engine::Sqlite).and_then(|(url, _)| project::sqlite_target(url, &base).ok()).map(|target| reylo_engine::sqlite::ReadableFile::new(&target));
                worker.place = Some(ReadPlace { id: place, dialect, database, base, db, file });
            }
            Self::Schema { place } => worker.read(runtime, place),
        }
    }
}

impl Reader {
    fn read(&mut self, runtime: &tokio::runtime::Runtime, key: PlaceId) {
        let Some(place) = self.place.as_mut().filter(|p| p.id == key) else { return };
        let dialect = place.dialect;
        let Some((url, name)) = place.database.clone() else {
            let _ = self.events.send(Event::Read { place: key, tables: Vec::new(), reserved: Vec::new() });
            return;
        };
        let (base, mut db) = (place.base.clone(), place.db.take());
        // ClickHouse answers over HTTP, which keeps no connection to hold between reads.
        let read = if name == Engine::Clickhouse {
            Ok(clickhouse_columns(&url).map(|rows| (rows, Vec::new())).map_err(reylo_migrate::Error::new))
        } else {
            runtime.block_on(async {
                let read = async {
                    if db.is_none() {
                        db = Some(match &place.file {
                            Some(file) => Db::Sqlite(file.open().map_err(|e| reylo_migrate::Error::new(e.to_string()))?),
                            None => Db::connect_read_only(&url, &base).await?,
                        });
                    }
                    list_columns(db.as_mut().expect("connected above"), name).await
                };
                tokio::time::timeout(TIMEOUT, read).await
            })
        };
        let (rows, reserved) = match read {
            Ok(Ok(found)) => found,
            failed => {
                let (why, lost) = match failed {
                    Ok(Err(e)) => (e.to_string(), !e.waited_for_a_lock()),
                    _ => (format!("the database took more than {} seconds to list its tables", TIMEOUT.as_secs()), true),
                };
                let _ = self.events.send(Event::Unavailable { place: key, why, lost, statement: None });
                return;
            }
        };
        if name != Engine::Sqlite {
            place.db = db;
        }
        let mut tables: Vec<Table> = Vec::new();
        for r in rows {
            // ClickHouse's type names its nullability, which the hover writes as `?`.
            let (ty, nullable) = match dialect {
                Dialect::ClickHouse => declared::clickhouse(r.text("ty")),
                Dialect::Postgres | Dialect::Sqlite | Dialect::Mysql | Dialect::SqlServer => (r.text("ty").to_string(), r.text("nn") != "1"),
            };
            let column = Column { name: r.text("c").to_string(), key: catalog_key(dialect, r.text("c")), ty, nullable };
            match tables.last_mut().filter(|t| t.schema == r.text("s") && t.name == r.text("t")) {
                Some(table) => table.columns.push(column),
                None => tables.push(Table { schema: r.text("s").to_string(), rank: r.text("sp").parse().ok(), name: r.text("t").to_string(), key: catalog_key(dialect, r.text("t")), columns: vec![column] }),
            }
        }
        let reserved = reserved.iter().map(|r| r.text("w").to_ascii_lowercase()).collect();
        let _ = self.events.send(Event::Read { place: key, tables, reserved });
    }
}

/// A database's columns, and on MySQL, whose reserved words change with its version, the words it lists.
async fn list_columns(connection: &mut Db, name: Engine) -> Result<(Vec<reylo_migrate::db::Row>, Vec<reylo_migrate::db::Row>), reylo_migrate::Error> {
    let rows = connection.rows(columns_query(name)).await?;
    let reserved = if name == Engine::Mysql { connection.rows("select cast(word as char) as w from information_schema.keywords where reserved = 1").await? } else { Vec::new() };
    Ok((rows, reserved))
}

/// ClickHouse's columns, as [`columns_query`] lists another database's: those of the URL's database, whose tables a statement names alone. A column holds no NULL unless its type is `Nullable`.
fn clickhouse_columns(url: &str) -> Result<Vec<reylo_migrate::db::Row>, String> {
    use reylo_engine::clients::clickhouse::{Outcome, Server};
    const NAMES: [&str; 6] = ["s", "t", "c", "ty", "nn", "sp"];
    let sql = columns_query(Engine::Clickhouse);
    match Server::of(url)?.ask(sql)? {
        Outcome::Rows(rows) | Outcome::Typed(_, rows) => Ok(rows.into_iter().map(|row| reylo_migrate::db::Row::new(NAMES.iter().map(|n| n.to_string()).collect(), row.iter().map(|v| v.as_str().map(str::to_string)).collect())).collect()),
        Outcome::Refused { message, .. } => Err(message),
        Outcome::Foreign(what) => Err(what),
    }
}

/// The tables the SQL files under a project's directory create: its migrations in order, then `schema.sql`, its statement of what it holds, which is found first.
fn created_in(home: &Path, dialect: Dialect) -> Vec<(PathBuf, Created)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(home.join("migrations")).into_iter().flatten().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "sql")).collect();
    files.sort();
    files.push(home.join("schema.sql"));
    let mut created = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let tree = syntax::parse(dialect, &text);
        created.extend(created_tables(dialect, &tokens(dialect, &tree, &text)).into_iter().map(|c| (file.clone(), c)));
    }
    created
}

/// A span of a document's tokens, kept apart from its text.
#[derive(Clone, Copy)]
struct Span {
    start: u32,
    end: u32,
    class: Class,
}

/// The reading of a MySQL document under the `sql_mode` that finds the least of it wrong, the
/// default's where it is no worse: the editor doesn't know the session's mode, and a `"name"` under
/// `ANSI_QUOTES`, a string a backslash ends under `NO_BACKSLASH_ESCAPES` and `COUNT (*)` under
/// `IGNORE_SPACE` are errors of the default mode alone. One mode reads the whole document, as one
/// session runs it, so a statement another mode reads differently can't excuse an error of its own.
fn mysql_reading<'s>(tree: syntax::Tree<'s>, written: &'s str) -> syntax::Tree<'s> {
    use syntax::mysql::{parse_tree_with, Options};
    // How much of the text sits in a statement with an error, then how many errors.
    let wrong = |tree: &syntax::Tree<'_>| {
        let spans = syntax::statements(Dialect::Mysql, tree);
        let mut bad: Vec<(u32, u32)> = tree.errors.iter().map(|e| spans.iter().copied().find(|&(start, end)| start <= e.start && e.start <= end).unwrap_or((e.start, e.end))).collect();
        bad.sort_unstable();
        bad.dedup();
        (bad.iter().map(|&(start, end)| end.saturating_sub(start)).sum::<u32>(), tree.errors.len())
    };
    let mut best = (wrong(&tree), tree);
    for mode in 1..8u8 {
        let opts = Options { ansi_quotes: mode & 1 != 0, backslash_escapes: mode & 2 == 0, ignore_space: mode & 4 != 0, ..Options::default() };
        let other = parse_tree_with(written, opts);
        let score = wrong(&other);
        if score < best.0 {
            best = (score, other);
        }
        if best.1.errors.is_empty() {
            break;
        }
    }
    best.1
}

/// What a document's text reads as, kept until the text changes.
struct Reading {
    spans: Vec<Span>,
    statements: Vec<(u32, u32)>,
    errors: Vec<(u32, u32, String)>,
    lines: Lines,
}

impl Reading {
    fn of(dialect: Dialect, text: &str) -> Reading {
        let written = for_grammar(dialect, text);
        let mut tree = syntax::parse(dialect, &written);
        if dialect == Dialect::Mysql && !tree.errors.is_empty() {
            tree = mysql_reading(tree, &written);
        }
        let toks = tokens(dialect, &tree, text);
        let spans: Vec<Span> = toks.iter().map(|t| Span { start: t.start, end: t.end, class: t.class }).collect();
        let last = spans.last().map_or(0, |s| s.end as usize);
        let errors = tree
            .errors
            .iter()
            .take(MAX_ERRORS)
            .map(|e| {
                let (start, end) = (e.start as usize, e.end as usize);
                // A message quotes the token as the grammar read it, which a placeholder isn't.
                let message = if end > start { e.message.replace(&written[start..end], &text[start..end]) } else { e.message.clone() };
                // What would have fit there, where it's a short list worth reading.
                let fits = syntax::expected(dialect, e);
                let message = match fits.as_slice() {
                    [] => message,
                    [one] => format!("{message}\nExpected {one}"),
                    [rest @ .., last] if fits.len() <= MAX_EXPECTED => format!("{message}\nExpected {} or {last}", rest.join(", ")),
                    _ => message,
                };
                // The end of the input is where its last token ends, not a blank line or a comment after it.
                if start >= last {
                    (last as u32, last as u32, message)
                } else {
                    (e.start, e.end, message)
                }
            })
            .collect();
        let statements = syntax::statements(dialect, &tree);
        Reading { spans, statements, errors, lines: Lines::new(text) }
    }

    /// The token at `offset`, or the name that ends there, where a cursor sits right after a word.
    fn token_at(&self, offset: usize) -> Option<usize> {
        let offset = offset as u32;
        let i = self.spans.partition_point(|t| t.end <= offset);
        if self.spans.get(i).is_some_and(|t| t.start <= offset) {
            return Some(i);
        }
        i.checked_sub(1).filter(|p| self.spans[*p].end == offset && matches!(self.spans[*p].class, Class::Word | Class::Quoted | Class::Variable))
    }

    /// The range of tokens in the statement around `offset`: the one holding it, else the last before it.
    fn statement_of(&self, offset: usize) -> (usize, usize) {
        let offset = offset as u32;
        let spans = &self.statements;
        let holding = spans.partition_point(|(a, _)| *a <= offset);
        let Some(&(start, end)) = holding.checked_sub(1).map(|i| &spans[i]).or(spans.first()) else { return (0, self.spans.len()) };
        // Text typed after the last statement's end still reads against it.
        let end = if spans.last() == Some(&(start, end)) { u32::MAX } else { end };
        (self.spans.partition_point(|t| t.start < start), self.spans.partition_point(|t| t.start < end))
    }

    fn toks<'s>(&self, text: &'s str, from: usize, to: usize) -> Vec<Tok<'s>> {
        self.spans[from..to].iter().map(|s| Tok { text: &text[s.start as usize..s.end as usize], start: s.start, end: s.end, class: s.class }).collect()
    }
}

struct Doc {
    text: String,
    version: i64,
    dir: Option<PathBuf>,
    /// The key of its [`Place`].
    place: Option<PlaceId>,
    epoch: Option<u64>,
    reading: Option<Reading>,
    /// What the last analysis of this text found.
    analysis: Option<Box<Analysis>>,
    found: Vec<Value>,
}

impl Doc {
    fn invalidate(&mut self) {
        self.epoch = None;
        self.reading = None;
        self.analysis = None;
        self.found.clear();
    }

    fn accepts(&self, place: &PlaceId, epoch: u64) -> bool {
        self.place.as_ref() == Some(place) && self.epoch == Some(epoch)
    }
}

/// What the main thread knows of a project.
struct Place {
    dialect: Dialect,
    tables: Vec<Table>,
    created: Vec<(PathBuf, Created)>,
    /// The words that need quotes as a name, in lower case.
    reserved: HashSet<String>,
    read_at: Option<Instant>,
    reading: bool,
    /// The failures last logged for the analysis and the schema read, so that a server that stays down is said once.
    said_by_analysis: Option<String>,
    said_by_read: Option<String>,
}

impl Place {
    fn new(dialect: Dialect) -> Place {
        let reserved = syntax::reserved_words(dialect).into_iter().map(str::to_ascii_lowercase).collect();
        Place { dialect, tables: Vec::new(), created: Vec::new(), reserved, read_at: None, reading: false, said_by_analysis: None, said_by_read: None }
    }
}

struct Server {
    locate: Sender<LocateJob>,
    analyze: Arc<Pool<AnalyzeJob>>,
    read: Arc<Pool<ReadJob>>,
    docs: HashMap<String, Doc>,
    places: Places<Place>,
    /// Last resolution per directory, independent of whether its document is still open.
    roots: HashMap<PathBuf, PlaceId>,
    next_epoch: u64,
    /// The documents to analyze, each with when it's due.
    pending: HashMap<String, Instant>,
    /// The documents whose database failed, whose project is looked at again when they next come due.
    retrying: HashSet<String>,
    initialized: bool,
    shutting_down: bool,
}

impl Server {
    fn new(locate: Sender<LocateJob>, analyze: Arc<Pool<AnalyzeJob>>, read: Arc<Pool<ReadJob>>) -> Server {
        Server { locate, analyze, read, docs: HashMap::new(), places: Places::new(), roots: HashMap::new(), next_epoch: 0, pending: HashMap::new(), retrying: HashSet::new(), initialized: false, shutting_down: false }
    }

    fn serve(&mut self, inbox: Receiver<Event>) -> i32 {
        loop {
            let wait = self.pending.values().map(|at| at.saturating_duration_since(Instant::now())).min().unwrap_or(Duration::from_secs(3600));
            match inbox.recv_timeout(wait) {
                Ok(Event::Message(Ok(message))) => {
                    if let Some(code) = self.handle(&message) {
                        return code;
                    }
                }
                Ok(Event::Message(Err(()))) => send(&json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "the message is not JSON" } })),
                Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => return i32::from(!self.shutting_down),
                Ok(event) => self.from_worker(event),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            let due: Vec<String> = self.pending.iter().filter(|(_, at)| **at <= now).map(|(uri, _)| uri.clone()).collect();
            for uri in due {
                self.pending.remove(&uri);
                self.analyze(&uri);
            }
        }
    }

    fn from_worker(&mut self, event: Event) {
        match event {
            Event::Located { uri, dir, epoch, place, dialect } => {
                if self.docs.get(&uri).is_some_and(|d| d.place.as_ref() == Some(&place)) && self.roots.get(&dir) == Some(&place) {
                    if self.docs[&uri].epoch == Some(epoch) {
                        self.read_schema(&place);
                        self.send_analysis(&uri, epoch);
                    }
                    return;
                }
                // The locator reports in registration order, even if the document that
                // prompted a lookup has closed. Its siblings still need the new identity.
                if let Some(dialect) = dialect {
                    if self.places.get(&place).is_none() {
                        self.places.insert(place.clone(), Place::new(dialect));
                    }
                } else {
                    self.places.remove(&place);
                }
                let previous = self.roots.insert(dir.clone(), place.clone());
                let moved = previous.as_ref() != Some(&place);
                let mut changed = Vec::new();
                for (file, doc) in &mut self.docs {
                    if doc.place.as_ref() == Some(&place) {
                        continue;
                    }
                    let current = *file == uri && doc.epoch == Some(epoch);
                    if current {
                        doc.invalidate();
                        doc.epoch = Some(epoch);
                        doc.place = Some(place.clone());
                    } else {
                        // A package can start or stop inheriting the project above it. Only
                        // revisit other roots on a transition, not on the resulting lookups.
                        let Some(old) = &doc.place else { continue };
                        if old.root != place.root {
                            let under_root = doc.dir.as_ref().is_some_and(|d| d.starts_with(&place.root));
                            if !moved || !(previous.as_ref() == Some(old) || under_root) {
                                continue;
                            }
                            // Another directory under the new root may still have its own
                            // project. Keep its answers until its own lookup says otherwise.
                            if doc.dir.as_ref() != Some(&dir) {
                                self.pending.insert(file.clone(), Instant::now());
                                continue;
                            }
                        }
                        doc.invalidate();
                        doc.place = None;
                        self.pending.insert(file.clone(), Instant::now());
                    }
                    self.retrying.remove(file);
                    changed.push(file.clone());
                }
                for file in changed {
                    self.publish(&file);
                }
                if self.docs.get(&uri).is_some_and(|d| d.accepts(&place, epoch)) {
                    self.read_schema(&place);
                    self.send_analysis(&uri, epoch);
                }
            }
            Event::Analyzed { uri, place, epoch, analysis, found } => {
                let Some(doc) = self.docs.get_mut(&uri).filter(|d| d.accepts(&place, epoch)) else { return };
                let Some(known) = self.places.get_mut(&place) else { return };
                known.said_by_analysis = None;
                doc.analysis = analysis;
                doc.found = found;
                self.publish(&uri);
            }
            Event::Read { place, tables, reserved } => {
                let Some(known) = self.places.get_mut(&place) else { return };
                let changed = known.read_at.is_some() && known.tables != tables;
                known.tables = tables;
                known.reserved = syntax::reserved_words(known.dialect).into_iter().map(str::to_ascii_lowercase).chain(reserved).collect();
                known.read_at = Some(Instant::now());
                known.reading = false;
                known.said_by_read = None;
                // The schema moved under the open files: what they said of it may no longer hold.
                if changed {
                    let now = Instant::now();
                    let mine: Vec<String> = self.docs.iter().filter(|(_, d)| d.place.as_ref() == Some(&place)).map(|(uri, _)| uri.clone()).collect();
                    for uri in mine {
                        self.pending.insert(uri, now);
                    }
                }
            }
            Event::Created { place, created } => {
                if let Some(known) = self.places.get_mut(&place) {
                    known.created = created;
                }
            }
            Event::Unavailable { place, why, lost, statement } => {
                let Some(known) = self.places.get_mut(&place) else { return };
                if let Some((uri, epoch)) = &statement {
                    if !self.docs.get(uri).is_some_and(|d| d.accepts(&place, *epoch)) {
                        return;
                    }
                } else {
                    known.reading = false;
                    known.read_at = Some(Instant::now());
                }
                if known.said_by_analysis.as_ref() != Some(&why) && known.said_by_read.as_ref() != Some(&why) {
                    log(&why);
                }
                *(if statement.is_none() { &mut known.said_by_read } else { &mut known.said_by_analysis }) = Some(why);
                // Try again later, for a server that comes back or a `.env` that was fixed.
                let retry = Instant::now() + RETRY;
                let mine: Vec<String> = self.docs.iter().filter(|(_, d)| d.place.as_ref() == Some(&place)).map(|(uri, _)| uri.clone()).collect();
                for uri in mine {
                    self.pending.entry(uri.clone()).or_insert(retry);
                    if lost {
                        self.retrying.insert(uri);
                    }
                }
            }
            _ => {}
        }
    }

    /// Asks for the schema and the project's files, unless a read is recent or under way.
    fn read_schema(&mut self, key: &PlaceId) {
        let Some(place) = self.places.get_mut(key) else { return };
        if place.reading || place.read_at.is_some_and(|at| at.elapsed() < FRESH) {
            return;
        }
        place.reading = true;
        self.read.send(ReadJob::Schema { place: key.clone() });
        let _ = self.locate.send(LocateJob::Files { place: key.clone() });
    }

    /// A document that's due: its project is looked at first, since the database it names may have changed, and answers with the analysis to run.
    fn analyze(&mut self, uri: &str) {
        let Some(doc) = self.docs.get_mut(uri) else { return };
        self.next_epoch += 1;
        let epoch = self.next_epoch;
        doc.epoch = Some(epoch);
        let failed = self.retrying.remove(uri);
        match doc.dir.clone() {
            Some(dir) => {
                let _ = self.locate.send(LocateJob::Find { uri: uri.to_string(), dir, failed, epoch });
            }
            None => self.send_analysis(uri, epoch),
        }
    }

    fn send_analysis(&mut self, uri: &str, epoch: u64) {
        let Some(doc) = self.docs.get_mut(uri) else { return };
        let Some(key) = doc.place.clone() else { return };
        let Some(place) = self.places.get(&key) else { return };
        let dialect = place.dialect;
        let exact = matches!(dialect, Dialect::Postgres | Dialect::Sqlite);
        let text = &doc.text;
        let reading = doc.reading.get_or_insert_with(|| Reading::of(dialect, text));
        // A file of several statements is a schema or a script, which no single analysis describes.
        if (exact && !reading.errors.is_empty()) || reading.statements.len() != 1 {
            return;
        }
        self.analyze.send(AnalyzeJob::Statement { uri: uri.to_string(), place: key, text: doc.text.clone(), epoch });
    }

    /// Answers one message; the exit code, once the client says to exit.
    fn handle(&mut self, message: &Value) -> Option<i32> {
        // A request whose method is no string still gets its answer.
        if let (Some(id), Some(method)) = (message.get("id"), message.get("method")) {
            if !method.is_string() {
                send(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32600, "message": "the method is not a string" } }));
                return None;
            }
        }
        let method = message["method"].as_str().unwrap_or("");
        let params = &message["params"];
        let Some(id) = message.get("id").filter(|_| !method.is_empty()) else {
            if method == "exit" {
                return Some(i32::from(!self.shutting_down));
            }
            // Before `initialize` and after `shutdown`, a notification is dropped.
            if self.initialized && !self.shutting_down {
                self.notified(method, params);
            }
            return None;
        };
        let answer: Result<Value, (i32, &str)> = match method {
            _ if self.shutting_down => Err((-32600, "the server is shutting down")),
            "initialize" if self.initialized => Err((-32600, "the server is already initialized")),
            "initialize" => {
                self.initialized = true;
                Ok(json!({
                    "capabilities": {
                        "positionEncoding": "utf-16",
                        "textDocumentSync": { "openClose": true, "change": 1, "save": { "includeText": false } },
                        "hoverProvider": true,
                        "definitionProvider": true,
                        "completionProvider": { "triggerCharacters": ["."] }
                    },
                    "serverInfo": { "name": "reylo", "version": env!("CARGO_PKG_VERSION") }
                }))
            }
            _ if !self.initialized => Err((-32002, "the server has not been initialized")),
            "shutdown" => {
                self.shutting_down = true;
                self.analyze.stop();
                self.read.stop();
                Ok(Value::Null)
            }
            "textDocument/hover" => Ok(self.hover(params)),
            "textDocument/completion" => Ok(self.completion(params)),
            "textDocument/definition" => Ok(self.definition(params)),
            _ => Err((-32601, "no such method")),
        };
        send(&match answer {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, text)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": text } }),
        });
        None
    }

    fn notified(&mut self, method: &str, params: &Value) {
        match method {
            "textDocument/didOpen" => {
                let d = &params["textDocument"];
                let uri = d["uri"].as_str().unwrap_or("").to_string();
                let dir = path_of(&uri).and_then(|p| p.parent().map(Path::to_path_buf));
                let doc = Doc { text: d["text"].as_str().unwrap_or("").to_string(), version: d["version"].as_i64().unwrap_or(0), dir, place: None, epoch: None, reading: None, analysis: None, found: Vec::new() };
                self.docs.insert(uri.clone(), doc);
                self.analyze(&uri);
            }
            "textDocument/didChange" => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                if let Some(doc) = self.docs.get_mut(&uri) {
                    // The server asks for whole documents: the last change holds the text.
                    if let Some(text) = params["contentChanges"].as_array().and_then(|c| c.last()).and_then(|c| c["text"].as_str()) {
                        doc.text = text.to_string();
                    }
                    doc.version = params["textDocument"]["version"].as_i64().unwrap_or(doc.version);
                    doc.invalidate();
                    self.publish(&uri);
                    self.pending.insert(uri, Instant::now() + QUIET);
                }
            }
            "textDocument/didSave" => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
                let Some(doc) = self.docs.get(uri) else { return };
                let Some(key) = doc.place.clone() else {
                    self.analyze(uri);
                    return;
                };
                // A save may have changed the schema: every open file of the project is read again.
                if let Some(place) = self.places.get_mut(&key) {
                    place.read_at = None;
                }
                self.read_schema(&key);
                let now = Instant::now();
                let mine: Vec<String> = self.docs.iter().filter(|(_, d)| d.place.as_ref() == Some(&key)).map(|(u, _)| u.clone()).collect();
                for u in mine {
                    self.pending.insert(u, now);
                }
            }
            "textDocument/didClose" => {
                let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
                self.docs.remove(uri);
                self.pending.remove(uri);
                self.retrying.remove(uri);
                send(&json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": { "uri": uri, "diagnostics": [] } }));
            }
            _ => {}
        }
    }

    /// Sends a document's syntax errors, and what the last analysis of this text found.
    fn publish(&mut self, uri: &str) {
        let Some(doc) = self.docs.get_mut(uri) else { return };
        let mut diagnostics: Vec<Value> = Vec::new();
        if let Some(place) = doc.place.as_ref().and_then(|p| self.places.get(p)) {
            let dialect = place.dialect;
            let text = &doc.text;
            let reading = doc.reading.get_or_insert_with(|| Reading::of(dialect, text));
            // A dialect read for its structure alone reports less exactly than its server, whose word stands.
            if matches!(dialect, Dialect::Postgres | Dialect::Sqlite) || doc.found.is_empty() {
                for (start, end, message) in &reading.errors {
                    diagnostics.push(diagnostic(text, &reading.lines, *start as usize, *end as usize, message, None));
                }
            }
        }
        diagnostics.extend(doc.found.iter().cloned());
        send(&json!({ "jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": { "uri": uri, "version": doc.version, "diagnostics": diagnostics } }));
    }

    /// The document a request names, read, with the byte offset of its position.
    fn at(&mut self, params: &Value) -> Option<(String, PlaceId, usize)> {
        let uri = params["textDocument"]["uri"].as_str()?.to_string();
        let doc = self.docs.get_mut(&uri)?;
        let key = doc.place.clone()?;
        let dialect = self.places.get(&key)?.dialect;
        let text = &doc.text;
        let reading = doc.reading.get_or_insert_with(|| Reading::of(dialect, text));
        let p = &params["position"];
        let offset = reading.lines.offset(text, p["line"].as_u64()? as u32, p["character"].as_u64()? as u32);
        self.read_schema(&key);
        Some((uri, key, offset))
    }

    fn hover(&mut self, params: &Value) -> Value {
        let Some((uri, key, offset)) = self.at(params) else { return Value::Null };
        let (doc, place) = (&self.docs[&uri], self.places.get(&key).expect("located above"));
        let reading = doc.reading.as_ref().expect("read above");
        let Some(index) = reading.token_at(offset) else { return Value::Null };
        let (from, to) = reading.statement_of(offset);
        // A `;` between statements belongs to none.
        if index < from || index >= to {
            return Value::Null;
        }
        let stmt = reading.toks(&doc.text, from, to);
        let names = scopes(place.dialect, &stmt);
        let Some(markdown) = describe(place, doc.analysis.as_deref(), &stmt, &names, index - from) else { return Value::Null };
        json!({ "contents": { "kind": "markdown", "value": markdown }, "range": range(&doc.text, &reading.lines, stmt[index - from].start as usize, stmt[index - from].end as usize) })
    }

    fn completion(&mut self, params: &Value) -> Value {
        let empty = json!({ "isIncomplete": false, "items": [] });
        let Some((uri, home, offset)) = self.at(params) else { return empty };
        let (doc, place) = (&self.docs[&uri], self.places.get(&home).expect("located above"));
        let reading = doc.reading.as_ref().expect("read above");
        let dialect = place.dialect;
        if in_comment_or_string(dialect, &doc.text, reading, offset) {
            return empty;
        }
        // Inside a quoted name, what's typed is the name so far, and the item replaces the whole token.
        let open = reading.spans.get(reading.spans.partition_point(|t| (t.end as usize) < offset)).filter(|t| {
            let closed = t.end - t.start >= 2 && doc.text.as_bytes()[t.end as usize - 1] == closing_quote(doc.text.as_bytes()[t.start as usize]);
            t.class == Class::Quoted && (t.start as usize) < offset && ((offset as u32) < t.end || !closed)
        });
        // A quote opened on an earlier line is no name being typed, and a completion's edit stays on one line.
        if open.is_some_and(|t| doc.text[t.start as usize..offset].contains('\n')) {
            return empty;
        }
        let bytes = doc.text.as_bytes();
        let mut start = offset;
        if let Some(t) = open {
            start = t.start as usize;
        } else {
            while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_' || bytes[start - 1] >= 0x80) {
                start -= 1;
            }
        }
        let prefix = if open.is_some() { &doc.text[start + 1..offset] } else { &doc.text[start..offset] };
        let (from, to) = reading.statement_of(start);
        // What the name being typed adds to the statement isn't part of what it already names.
        let stmt: Vec<Tok<'_>> = reading.toks(&doc.text, from, to).into_iter().filter(|t| !(t.start as usize == start && (open.is_some() || t.end as usize == offset))).collect();
        let names = scopes(dialect, &stmt);
        let before_count = stmt.partition_point(|t| (t.end as usize) <= start);
        // The query the cursor is in: that of the token before it, or the statement's own.
        let here = before_count.saturating_sub(1);
        let mut items = Vec::new();
        match before_count.checked_sub(1).map(|i| stmt[i]) {
            Some(last) if last.is_punct(".") => {
                if let Some(q) = before_count.checked_sub(2).map(|i| stmt[i]).filter(Tok::is_name) {
                    let word = key(dialect, &q);
                    // In `from app.` the name before the dot is a schema, whatever else it is read as.
                    let names_a_table = names.source_at(q.at()).is_some_and(|s| s.at == q.at());
                    let source = names.source(here, &word).filter(|_| !names_a_table);
                    match source {
                        Some(source) => complete_source(place, &names, here, source, &mut items),
                        None => {
                            if let Some(cte) = names.cte(here, &word).filter(|_| !names_a_table) {
                                items.extend(cte.columns.iter().map(|c| column_item(place, &c.name, &c.key, format!("{}.{}", cte.name, c.name))));
                            }
                            for table in place.tables.iter().filter(|t| catalog_key(dialect, &t.schema) == word) {
                                items.push(json!({ "label": table.name, "kind": 7, "detail": format!("{}.{} ({} columns)", table.schema, table.name, table.columns.len()), "insertText": quoted(place, &table.name) }));
                            }
                        }
                    }
                }
            }
            Some(last) if last.is_any(&["FROM", "JOIN", "INTO", "UPDATE", "TABLE"]) => {
                items.extend(place.tables.iter().map(|t| table_item(place, t)));
                for q in names.chain(here) {
                    items.extend(names.queries[q].ctes.iter().map(|c| json!({ "label": c.name, "kind": 7, "detail": "WITH query", "sortText": format!("0{}", c.name), "insertText": quoted(place, spelled(place, &c.name, &c.key)), "reads": spelled(place, &c.name, &c.key) })));
                }
            }
            _ => {
                for q in names.chain(here) {
                    for s in &names.queries[q].sources {
                        complete_source(place, &names, here, s, &mut items);
                        if let Some(alias) = &s.alias {
                            let reads = spelled(place, alias, s.alias_key.as_deref().unwrap_or(alias));
                            items.push(json!({ "label": alias, "kind": 6, "detail": format!("alias of {}", s.name), "insertText": quoted(place, reads), "reads": reads }));
                        }
                    }
                }
                if open.is_none() {
                    let upper = prefix.chars().next().is_some_and(char::is_uppercase);
                    for word in syntax::keywords(dialect) {
                        let label = if upper { word.to_ascii_uppercase() } else { word.to_ascii_lowercase() };
                        items.push(json!({ "label": label, "kind": 14 }));
                    }
                }
            }
        }
        let wanted = prefix.to_lowercase();
        items.retain(|i| i["label"].as_str().is_some_and(|l| l.to_lowercase().starts_with(&wanted)));
        let mut seen = HashSet::new();
        items.retain(|i| seen.insert((i["label"].as_str().unwrap_or("").to_string(), i["kind"].as_u64(), i["insertText"].as_str().unwrap_or("").to_string())));
        if let Some(t) = open {
            let quote = doc.text[t.start as usize..].chars().next().unwrap_or('"');
            let close = closing_quote(quote as u8) as char;
            // What's between the cursor and the next quote, where that quote is on this line.
            let rest = &doc.text[offset..t.end as usize];
            let inner = rest.strip_suffix(close).filter(|r| !r.contains('\n'));
            let plain = inner.is_some_and(|r| r.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$'));
            for item in &mut items {
                let label = item["label"].as_str().unwrap_or("").to_string();
                let written = item["insertText"].as_str().map_or_else(|| label.clone(), str::to_string);
                let reads = item["reads"].as_str().unwrap_or(&label).to_string();
                // Inside its quotes a name is written quoted, whether it needs them or not, after the schema a table off the search path needs.
                let qualifier = written.strip_suffix(quoted(place, &reads).as_str()).unwrap_or("");
                let name = reads.replace(close, &format!("{close}{close}"));
                // The name's own text up to its closing quote is replaced. Past anything else, that quote may be another name's, so the text stays and the name is left for its quote.
                let whole_name = plain || inner.is_some_and(|r| reads.to_lowercase() == format!("{prefix}{r}").to_lowercase());
                let (end, written) = match (whole_name, inner) {
                    (true, _) => (t.end as usize, format!("{qualifier}{quote}{name}{close}")),
                    (false, Some(_)) => (offset, format!("{qualifier}{quote}{name}")),
                    (false, None) => (offset, format!("{qualifier}{quote}{name}{close}")),
                };
                item["filterText"] = json!(format!("{quote}{label}"));
                item["textEdit"] = json!({ "range": range(&doc.text, &reading.lines, t.start as usize, end), "newText": written });
                item.as_object_mut().expect("an item").remove("insertText");
            }
        }
        for item in &mut items {
            item.as_object_mut().expect("an item").remove("reads");
        }
        json!({ "isIncomplete": false, "items": items })
    }

    fn definition(&mut self, params: &Value) -> Value {
        let Some((uri, key_of_place, offset)) = self.at(params) else { return Value::Null };
        let (doc, place) = (&self.docs[&uri], self.places.get(&key_of_place).expect("located above"));
        let reading = doc.reading.as_ref().expect("read above");
        let Some(index) = reading.token_at(offset) else { return Value::Null };
        let (from, to) = reading.statement_of(offset);
        if index < from || index >= to {
            return Value::Null;
        }
        let stmt = reading.toks(&doc.text, from, to);
        let names = scopes(place.dialect, &stmt);
        let i = index - from;
        let t = stmt[i];
        let here = |at: (u32, u32)| json!({ "uri": uri, "range": range(&doc.text, &reading.lines, at.0 as usize, at.1 as usize) });
        // A parameter's first use.
        if t.class == Class::Variable {
            let first = stmt.iter().find(|o| o.class == Class::Variable && o.text == t.text).unwrap_or(&t);
            return here(first.at());
        }
        if !t.is_name() || (t.class == Class::Word && t.is_any(RESERVED)) {
            return Value::Null;
        }
        let dialect = place.dialect;
        let word = key(dialect, &t);
        let in_files = |source: &Source, column: Option<&str>| -> Option<Value> { self.created_at(place, source, column) };
        // A table reference, at its name or its alias.
        if let Some(s) = names.source_at(t.at()) {
            if s.kind == SourceKind::Table && s.schema.is_none() {
                if let Some(c) = names.cte(i, &s.key) {
                    return here(c.at);
                }
            }
            return in_files(s, None).unwrap_or(Value::Null);
        }
        let qualifier = i.checked_sub(2).filter(|q| stmt[q + 1].is_punct(".") && stmt[*q].is_name()).map(|q| key(dialect, &stmt[q]));
        if let Some(q) = qualifier {
            let Some(s) = names.source(i, &q) else {
                return names.cte(i, &q).map_or(Value::Null, |c| here(c.at));
            };
            if s.kind == SourceKind::Table && s.schema.is_none() {
                if let Some(c) = names.cte(i, &s.key) {
                    return here(c.at);
                }
            }
            return in_files(s, Some(&word)).unwrap_or(Value::Null);
        }
        // The first part of `alias.column`.
        if stmt.get(i + 1).is_some_and(|n| n.is_punct(".")) {
            if let Some(s) = names.source(i, &word) {
                return match s.alias_at {
                    Some(at) => here(at),
                    None => in_files(s, None).unwrap_or(Value::Null),
                };
            }
        }
        // A column of the nearest query that has one of that name.
        for q in names.chain(i) {
            for s in names.queries[q].sources.iter().filter(|s| has_column(place, &names, i, s, &word)) {
                // A WITH query's column is defined by that query.
                if s.kind == SourceKind::Table && s.schema.is_none() {
                    if let Some(c) = names.cte(i, &s.key) {
                        return here(c.at);
                    }
                }
                if let Some(found) = in_files(s, Some(&word)) {
                    return found;
                }
            }
        }
        Value::Null
    }

    /// Where the project's files create `source`'s table, or a column of it. An open file is read as it stands in the editor.
    fn created_at(&self, place: &Place, source: &Source, column: Option<&str>) -> Option<Value> {
        if source.kind != SourceKind::Table {
            return None;
        }
        let table = find_table(place, source.schema.as_deref(), &source.key);
        let matches = |c: &Created| {
            c.key == source.key
                && match table {
                    Some(t) => match c.schema.as_deref() {
                        Some(s) => s == catalog_key(place.dialect, &t.schema),
                        // A file that names no schema creates the table where the search path puts it.
                        None => t.rank.is_some(),
                    },
                    None => source.schema.is_none() || c.schema == source.schema,
                }
        };
        let files: HashSet<&Path> = place.created.iter().map(|(f, _)| f.as_path()).collect();
        let open: Vec<(&Path, &str)> = files.into_iter().filter_map(|f| self.docs.get(&uri_of(f)).map(|d| (f, d.text.as_str()))).collect();
        let edited: Vec<(PathBuf, Created)> = open
            .iter()
            .flat_map(|(f, text)| {
                let tree = syntax::parse(place.dialect, text);
                created_tables(place.dialect, &tokens(place.dialect, &tree, text)).into_iter().map(|c| (f.to_path_buf(), c)).collect::<Vec<_>>()
            })
            .collect();
        let is_open = |f: &Path| open.iter().any(|(o, _)| *o == f);
        // Migrations in order, then `schema.sql`, and the last that creates it is the one that holds.
        let mut all: Vec<&(PathBuf, Created)> = place.created.iter().filter(|(f, _)| !is_open(f)).chain(edited.iter()).collect();
        all.sort_by_key(|(f, _)| (f.file_name().is_some_and(|n| n == "schema.sql"), f.clone()));
        let (file, c) = all.into_iter().rev().find(|(_, c)| matches(c))?;
        let at = match column {
            Some(column) => c.columns.iter().find(|x| x.0 == column)?.1,
            None => c.at,
        };
        let target = uri_of(file);
        let text = self.docs.get(&target).map(|d| d.text.clone()).or_else(|| std::fs::read_to_string(file).ok())?;
        let lines = Lines::new(&text);
        Some(json!({ "uri": target, "range": range(&text, &lines, at.0 as usize, at.1 as usize) }))
    }
}

/// The character that closes a quoted name opened by `open`.
fn closing_quote(open: u8) -> u8 {
    if open == b'[' {
        b']'
    } else {
        open
    }
}

/// Whether the cursor sits inside a comment or a string, where no completion applies.
fn in_comment_or_string(dialect: Dialect, text: &str, reading: &Reading, offset: usize) -> bool {
    let i = reading.spans.partition_point(|t| (t.end as usize) <= offset);
    if let Some(t) = reading.spans.get(i).filter(|t| (t.start as usize) < offset) {
        return t.class == Class::String;
    }
    // The trivia between the token before the cursor and the cursor.
    let gap_start = i.checked_sub(1).map_or(0, |p| reading.spans[p].end as usize);
    in_comment(dialect, text, gap_start, offset)
}

/// Whether `offset` is inside a comment of the trivia that runs from `from`, the comments read as
/// the dialect reads them (`reylo_engine_core::lexical`), and SQL Server's as `--` and `/* */`.
fn in_comment(dialect: Dialect, text: &str, from: usize, offset: usize) -> bool {
    use reylo_engine_core::dialect::Dialect as Core;
    let rules = match dialect {
        Dialect::Postgres => reylo_engine_core::lexical::Rules::of(Core::Postgres),
        Dialect::Sqlite => reylo_engine_core::lexical::Rules::of(Core::Sqlite),
        Dialect::Mysql => reylo_engine_core::lexical::Rules::of(Core::Mysql),
        Dialect::ClickHouse => reylo_engine_core::lexical::Rules::of(Core::Clickhouse),
        Dialect::SqlServer => {
            let gap = &text[from..offset];
            return gap.rfind("/*").is_some_and(|open| !gap[open..].contains("*/")) || gap.rsplit(['\n', '\r']).next().unwrap_or("").contains("--");
        }
    };
    let b = text.as_bytes();
    let mut i = from;
    while i < offset {
        // A line comment holds the cursor at its line's end too; a block comment, before its `*/`.
        let (end, holds) = if rules.line_comment_at(b, i) {
            let end = rules.line_comment_end(b, i);
            (end, offset <= end)
        } else if b[i..].starts_with(b"/*") {
            let end = rules.block_comment_end(b, i).unwrap_or(b.len());
            (end, offset < end || end == b.len())
        } else {
            i += 1;
            continue;
        };
        if holds {
            return true;
        }
        i = end;
    }
    false
}

fn complete_source(place: &Place, names: &Scopes, at: usize, source: &Source, items: &mut Vec<Value>) {
    match &source.kind {
        SourceKind::Derived(columns) => items.extend(columns.iter().map(|c| column_item(place, &c.name, &c.key, format!("{}.{}", source.name, c.name)))),
        SourceKind::Function => {}
        SourceKind::Table => {
            if source.schema.is_none() {
                if let Some(cte) = names.cte(at, &source.key) {
                    items.extend(cte.columns.iter().map(|c| column_item(place, &c.name, &c.key, format!("{}.{}", cte.name, c.name))));
                    return;
                }
            }
            if let Some(table) = find_table(place, source.schema.as_deref(), &source.key) {
                items.extend(table.columns.iter().map(|c| column_item(place, &c.name, &c.key, format!("{}.{}", table.name, column_line(c)))));
            }
        }
    }
}

fn column_item(place: &Place, name: &str, key: &str, detail: String) -> Value {
    let reads = spelled(place, name, key);
    json!({ "label": name, "kind": 5, "detail": detail, "insertText": quoted(place, reads), "reads": reads })
}

/// The spelling that reaches a name declared in the text: on Postgres, which folds a bare name to lower case, its key.
fn spelled<'n>(place: &Place, name: &'n str, key: &'n str) -> &'n str {
    if place.dialect == Dialect::Postgres {
        key
    } else {
        name
    }
}

/// A table, as a bare name where that name reaches it, and with its schema where it doesn't.
fn table_item(place: &Place, table: &Table) -> Value {
    let reached = find_table(place, None, &table.key).is_some_and(|t| std::ptr::eq(t, table));
    let name = quoted(place, &table.name);
    let (insert, shown) = if reached { (name, table.name.clone()) } else { (format!("{}.{name}", quoted(place, &table.schema)), format!("{}.{}", table.schema, table.name)) };
    json!({ "label": table.name, "kind": 7, "detail": format!("{shown} ({} columns)", table.columns.len()), "sortText": format!("{}{}", if reached { 0 } else { 1 }, table.name), "insertText": insert })
}

/// A name as the dialect reads it back: bare where it can be, and quoted where it can't.
fn quoted(place: &Place, name: &str) -> String {
    let dialect = place.dialect;
    let letter = |c: char| if dialect == Dialect::Postgres { c.is_ascii_lowercase() } else { c.is_ascii_alphabetic() };
    let first = name.chars().next().is_some_and(|c| c == '_' || letter(c));
    let rest = name.chars().all(|c| c == '_' || c.is_ascii_digit() || letter(c));
    if first && rest && !place.reserved.contains(&name.to_ascii_lowercase()) && !RESERVED.iter().any(|w| w.eq_ignore_ascii_case(name)) {
        return name.to_string();
    }
    match dialect {
        Dialect::Mysql => format!("`{}`", name.replace('`', "``")),
        // ClickHouse reads a backslash in backquotes as an escape, as it does in a string.
        Dialect::ClickHouse => format!("`{}`", name.replace('\\', "\\\\").replace('`', "\\`")),
        Dialect::SqlServer => format!("[{}]", name.replace(']', "]]")),
        Dialect::Postgres | Dialect::Sqlite => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

fn columns_query(dialect: Engine) -> &'static str {
    match dialect {
        // A column's type as the descriptor labels it: the type's own name, bare in `pg_catalog` and else qualified and quoted where it must be (`public."Role"`), with the modifier `format_type` writes (`varchar(255)`, `numeric(10,2)`, `timestamptz(3)`, `geometry(Point,4326)`), but an interval's fields and a time's default precision, and `[]` for an array, which is a type whose input is `array_in`, as the engine reads one: `oidvector` and `int2vector` have elements, but are no arrays.
        Engine::Postgres => r#"select n.nspname as s, c.relname as t, a.attname as c, case when xn.nspname = 'pg_catalog' then x.typname else (case when xn.nspname ~ '^[a-z_][a-z0-9_]*$' then xn.nspname else '"' || replace(xn.nspname, '"', '""') || '"' end) || '.' || (case when x.typname ~ '^[a-z_][a-z0-9_]*$' then x.typname else '"' || replace(x.typname, '"', '""') || '"' end) end || case when m.modifier = '(6)' and x.typname in ('time', 'timetz', 'timestamp', 'timestamptz') then '' else m.modifier end || case when e.oid is null then '' else '[]' end as ty, case when a.attnotnull then '1' else '0' end as nn, coalesce(pg_catalog.array_position(pg_catalog.current_schemas(false), n.nspname)::pg_catalog.text, '') as sp from pg_catalog.pg_attribute a join pg_catalog.pg_class c on c.oid = a.attrelid join pg_catalog.pg_namespace n on n.oid = c.relnamespace join pg_catalog.pg_type ty on ty.oid = a.atttypid left join pg_catalog.pg_type e on ty.typinput = 'pg_catalog.array_in'::pg_catalog.regproc and e.oid = ty.typelem join pg_catalog.pg_type x on x.oid = coalesce(e.oid, ty.oid) join pg_catalog.pg_namespace xn on xn.oid = x.typnamespace cross join lateral (select case when a.atttypmod < 0 or x.typname = 'interval' then '' else coalesce(substring(pg_catalog.format_type(a.atttypid, a.atttypmod) from '\([^()]*\)'), '') end as modifier) m where c.relkind in ('r', 'v', 'm', 'f', 'p') and a.attnum > 0 and not a.attisdropped and n.nspname not in ('pg_catalog', 'information_schema') and n.nspname not like 'pg\_toast%' order by n.nspname, c.relname, a.attnum"#,
        Engine::Mysql => "select cast(table_schema as char) as s, cast(table_name as char) as t, cast(column_name as char) as c, cast(column_type as char) as ty, if(is_nullable = _utf8mb4'NO', '1', '0') as nn, '0' as sp from information_schema.columns where table_schema = database() order by table_name, ordinal_position",
        // A bare name reaches the login's default schema first, then `dbo`.
        Engine::Sqlserver => "select s.name as s, o.name as t, c.name as c, case when ty.is_user_defined = 1 then ty.name when ty.name in ('char', 'varchar', 'binary', 'varbinary') then ty.name + '(' + case when c.max_length = -1 then 'max' else convert(nvarchar(10), c.max_length) end + ')' when ty.name in ('nchar', 'nvarchar') then ty.name + '(' + case when c.max_length = -1 then 'max' else convert(nvarchar(10), c.max_length / 2) end + ')' when ty.name in ('decimal', 'numeric') then ty.name + '(' + convert(nvarchar(10), c.precision) + ', ' + convert(nvarchar(10), c.scale) + ')' when ty.name in ('datetime2', 'time', 'datetimeoffset') then ty.name + '(' + convert(nvarchar(10), c.scale) + ')' else ty.name end as ty, case when c.is_nullable = 0 then '1' else '0' end as nn, case when s.name = schema_name() then '1' when s.name = 'dbo' then '2' else '' end as sp from sys.columns c join sys.objects o on o.object_id = c.object_id join sys.schemas s on s.schema_id = o.schema_id join sys.types ty on ty.user_type_id = c.user_type_id where o.type in ('U', 'V') and o.is_ms_shipped = 0 order by s.name, o.name, c.column_id",
        // A primary key holds NULL unless it is the rowid, or the table is WITHOUT ROWID. A lone INTEGER key is the rowid unless SQLite made it an index of its own, as it does `integer primary key desc`, however the declaration is spaced or commented.
        // A column declared with no type holds any value, which the hover writes as `ANY`, as STRICT does.
        Engine::Sqlite => "select 'main' as s, m.name as t, p.name as c, case when p.type = '' then 'ANY' else p.type end as ty, case when p.\"notnull\" or (p.pk > 0 and (select l.wr from pragma_table_list l where l.schema = 'main' and l.name = m.name)) or (p.pk = 1 and lower(p.type) = 'integer' and (select count(*) from pragma_table_xinfo(m.name) q where q.pk > 0) = 1 and not exists (select 1 from pragma_index_list(m.name) i where i.origin = 'pk')) then '1' else '0' end as nn, '0' as sp from sqlite_schema m join pragma_table_xinfo(m.name) p where m.type in ('table', 'view') and m.name not like 'sqlite\\_%' escape '\\' order by m.name, p.cid",
        // ClickHouse answers over its HTTP interface (clickhouse_columns); a column holds no NULL unless its type is `Nullable`.
        Engine::Clickhouse => "SELECT database AS s, table AS t, name AS c, type AS ty, if(startsWith(type, 'Nullable(') OR startsWith(type, 'LowCardinality(Nullable('), '0', '1') AS nn, '0' AS sp FROM system.columns WHERE database = currentDatabase() ORDER BY table, position",
    }
}

/// The byte offset of a UTF-16 offset into `text`, clamped to its end.
fn byte_of(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (byte, c) in text.char_indices() {
        if seen >= units {
            return byte;
        }
        seen += c.len_utf16();
    }
    text.len()
}

fn range(text: &str, lines: &Lines, start: usize, end: usize) -> Value {
    let (a, b) = (lines.position(text, start), lines.position(text, end.max(start)));
    json!({ "start": { "line": a.0, "character": a.1 }, "end": { "line": b.0, "character": b.1 } })
}

fn diagnostic(text: &str, lines: &Lines, start: usize, end: usize, message: &str, code: Option<&str>) -> Value {
    let message = code.map_or(message, |code| without_code(message, code));
    let mut out = json!({ "range": range(text, lines, start, end), "severity": 1, "source": "reylo", "message": message });
    if let Some(code) = code {
        out["code"] = json!(code);
    }
    out
}

/// A database's message without the code it ends with, which an editor shows beside it from the diagnostic's `code`: Postgres's SQLSTATE (`(42703)`), and the name MySQL and ClickHouse give their error numbers (`(ER_BAD_FIELD_ERROR)`, `(UNKNOWN_IDENTIFIER)`). A command line, which has no place for the code, keeps it.
fn without_code<'m>(message: &'m str, code: &str) -> &'m str {
    let Some((head, last)) = message.strip_suffix(')').and_then(|m| m.rsplit_once(" (")) else { return message };
    let named = last.len() > 2 && last.starts_with(|c: char| c.is_ascii_uppercase()) && last.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    if last == code || named { head.trim_end() } else { message }
}

/// The table a name reaches: in its schema, or the first on the search path.
fn find_table<'p>(place: &'p Place, schema: Option<&str>, key: &str) -> Option<&'p Table> {
    let mut named = place.tables.iter().filter(|t| t.key == key);
    match schema {
        Some(schema) => named.find(|t| catalog_key(place.dialect, &t.schema) == schema),
        None => named.filter(|t| t.rank.is_some()).min_by_key(|t| t.rank),
    }
}

fn qualified(table: &Table) -> String {
    if table.rank.is_some() {
        table.name.clone()
    } else {
        format!("{}.{}", table.schema, table.name)
    }
}

/// A table column's name, then its declared type.
fn column_line(c: &Column) -> String {
    format!("{} {}{}", c.name, c.ty, if c.nullable { "?" } else { "" })
}

fn table_markdown(table: &Table) -> String {
    let lines: Vec<String> = table.columns.iter().map(|c| format!("  {}", column_line(c))).collect();
    format!("```sql\n{} (\n{}\n)\n```", qualified(table), lines.join(",\n"))
}

/// Whether `source` has a column of this key, as far as what it reads says.
fn has_column(place: &Place, names: &Scopes, at: usize, source: &Source, word: &str) -> bool {
    match &source.kind {
        SourceKind::Derived(columns) => columns.iter().any(|c| c.key == word),
        SourceKind::Function => false,
        SourceKind::Table => {
            if source.schema.is_none() {
                if let Some(cte) = names.cte(at, &source.key) {
                    return cte.columns.iter().any(|c| c.key == word);
                }
            }
            find_table(place, source.schema.as_deref(), &source.key).is_some_and(|t| t.columns.iter().any(|c| c.key == word))
        }
    }
}

/// What a source's column reads as on hover.
fn column_markdown(place: &Place, names: &Scopes, at: usize, source: &Source, word: &str, result: &str) -> Option<String> {
    let bare = |owner: &str, column: &str| format!("```sql\n{owner}.{column}\n```{result}");
    match &source.kind {
        SourceKind::Derived(columns) => columns.iter().find(|c| c.key == word).map(|c| bare(&source.name, &c.name)),
        SourceKind::Function => None,
        SourceKind::Table => {
            if source.schema.is_none() {
                if let Some(cte) = names.cte(at, &source.key) {
                    return cte.columns.iter().find(|c| c.key == word).map(|c| bare(&cte.name, &c.name));
                }
            }
            let table = find_table(place, source.schema.as_deref(), &source.key)?;
            table.columns.iter().find(|c| c.key == word).map(|c| format!("```sql\n{}.{}\n```{result}", qualified(table), column_line(c)))
        }
    }
}

/// What a source itself reads as on hover.
fn source_markdown(place: &Place, names: &Scopes, at: usize, source: &Source) -> Option<String> {
    let list = |name: &str, columns: &[Named]| format!("```sql\n{name} (\n{}\n)\n```", columns.iter().map(|c| format!("  {}", c.name)).collect::<Vec<_>>().join(",\n"));
    match &source.kind {
        SourceKind::Derived(columns) => Some(list(&source.name, columns)),
        SourceKind::Function => None,
        SourceKind::Table => {
            if source.schema.is_none() {
                if let Some(cte) = names.cte(at, &source.key) {
                    return Some(list(&cte.name, &cte.columns));
                }
            }
            find_table(place, source.schema.as_deref(), &source.key).map(table_markdown)
        }
    }
}

/// What hover says of the token at `at` of the statement `stmt`.
fn describe(place: &Place, analysis: Option<&Analysis>, stmt: &[Tok<'_>], names: &Scopes, at: usize) -> Option<String> {
    let t = stmt[at];
    let field = |name: &str, ty: &Type, nullable: bool| format!("{name}: {}", declared::slot(engine(place.dialect), ty, nullable));
    let output_field = |c: &reylo_engine_core::api::Column| format!("{}: {}", c.name, declared::column(engine(place.dialect), c));
    if t.class == Class::Variable {
        let bare = t.text.trim_start_matches([':', '$', '@', '?']);
        let p = analysis?.params.iter().find(|p| p.name == bare)?;
        return Some(format!("```sql\n{}\n```", field(t.text, &p.ty, p.nullable)));
    }
    if at == 0 && t.class == Class::Word {
        let a = analysis?;
        let mut lines = vec![format!("-- {} ({})", t.text.to_ascii_uppercase(), a.cardinality.as_str().replace('_', " "))];
        lines.extend(a.params.iter().map(|p| format!("-- param {}", field(&p.name, &p.ty, p.nullable))));
        lines.extend(a.columns.iter().map(output_field));
        return Some(format!("```sql\n{}\n```", lines.join("\n")));
    }
    if !t.is_name() || (t.class == Class::Word && t.is_any(RESERVED)) {
        return None;
    }
    let dialect = place.dialect;
    let word = key(dialect, &t);
    // Only the outermost query's select list writes the result, and only where the columns line up.
    let output = output_column(stmt, at).filter(|_| names.of_token[at] == 0).and_then(|k| {
        let a = analysis?;
        let (from, to) = select_list(stmt)?;
        (items(stmt, from, to).len() == a.columns.len()).then(|| a.columns.get(k)).flatten()
    });
    let result = output.map(|c| format!("\n\nIn this result: `{}`", output_field(c))).unwrap_or_default();
    let qualifier = at.checked_sub(2).filter(|q| stmt[q + 1].is_punct(".") && stmt[*q].is_name()).map(|q| key(dialect, &stmt[q]));
    // A table reference, at its name or its alias.
    if let Some(s) = names.source_at(t.at()) {
        return source_markdown(place, names, at, s);
    }
    if let Some(q) = &qualifier {
        return match names.source(at, q) {
            Some(s) => column_markdown(place, names, at, s, &word, &result),
            None => names.cte(at, q).and_then(|c| c.columns.iter().find(|x| x.key == word).map(|x| format!("```sql\n{}.{}\n```{result}", c.name, x.name))),
        };
    }
    if stmt.get(at + 1).is_some_and(|n| n.is_punct(".")) {
        if let Some(s) = names.source(at, &word) {
            return source_markdown(place, names, at, s);
        }
    }
    // A column of the nearest query that has one of that name.
    for q in names.chain(at) {
        let found: Vec<String> = names.queries[q].sources.iter().filter_map(|s| column_markdown(place, names, at, s, &word, &result)).collect();
        if !found.is_empty() {
            return Some(found.join("\n\n"));
        }
    }
    output.map(|c| format!("```sql\n{}\n```", output_field(c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lookup_cannot_submit_an_edit_or_a_reopened_document() {
        let (locate, lookups) = mpsc::channel();
        let mut server = Server::new(locate, Pool::new(mpsc::channel().0), Pool::new(mpsc::channel().0));
        let uri = "file:///app/q.sql";
        let open = json!({ "textDocument": { "uri": uri, "text": "select 1", "version": 1 } });
        let answer = || {
            let LocateJob::Find { uri, dir, epoch, .. } = lookups.try_recv().unwrap() else { panic!("expected a lookup") };
            Event::Located { uri, dir, epoch, place: PlaceId { root: "/app".into(), generation: 0 }, dialect: Some(Dialect::Sqlite) }
        };
        server.notified("textDocument/didOpen", &open);
        let first = answer();
        server.notified("textDocument/didChange", &json!({ "textDocument": { "uri": uri, "version": 2 }, "contentChanges": [{ "text": "select 2" }] }));
        server.from_worker(first);
        assert!(server.docs[uri].place.is_none() && server.analyze.take().is_none());
        server.analyze(uri);
        let second = answer();
        server.notified("textDocument/didClose", &open);
        server.notified("textDocument/didOpen", &open);
        server.from_worker(second);
        assert!(server.docs[uri].place.is_none() && server.analyze.take().is_none());
        let before_save = answer();
        server.notified("textDocument/didSave", &open);
        server.from_worker(before_save);
        assert!(server.docs[uri].place.is_none() && server.analyze.take().is_none());
        server.from_worker(answer());
        assert!(matches!(server.analyze.take(), Some(AnalyzeJob::Statement { text, .. }) if text == "select 1"));
    }

    #[test]
    fn a_closed_files_lookup_can_still_relocate_a_sibling() {
        let mut server = Server::new(mpsc::channel().0, Pool::new(mpsc::channel().0), Pool::new(mpsc::channel().0));
        let dir = PathBuf::from("/app/package");
        let sibling = "file:///app/package/a.sql";
        let trigger = "file:///app/package/b.sql";
        let open = |uri: &str| json!({ "textDocument": { "uri": uri, "text": "select 1" } });
        server.notified("textDocument/didOpen", &open(sibling));
        let parent = PlaceId { root: "/app".into(), generation: 0 };
        server.from_worker(Event::Located { uri: sibling.into(), dir: dir.clone(), epoch: server.next_epoch, place: parent.clone(), dialect: Some(Dialect::Sqlite) });
        let AnalyzeJob::Statement { epoch, .. } = server.analyze.take().unwrap() else { panic!("expected a statement") };
        server.notified("textDocument/didOpen", &open(trigger));
        server.notified("textDocument/didClose", &open(trigger));
        let package = PlaceId { root: dir.clone(), generation: 0 };
        server.from_worker(Event::Located { uri: trigger.into(), dir, epoch: server.next_epoch, place: package, dialect: Some(Dialect::Sqlite) });
        server.from_worker(Event::Analyzed { uri: sibling.into(), place: parent, epoch, analysis: None, found: vec![json!("late")] });
        assert!(server.docs[sibling].place.is_none() && server.docs[sibling].found.is_empty());
        assert!(server.pending.contains_key(sibling));
    }

    #[test]
    fn moving_one_package_rechecks_its_previous_siblings_once() {
        let mut server = Server::new(mpsc::channel().0, Pool::new(mpsc::channel().0), Pool::new(mpsc::channel().0));
        let resolve = |server: &mut Server, dir: &str, root: &str| {
            let uri = format!("file://{dir}/q.sql");
            server.pending.remove(&uri);
            if server.docs.contains_key(&uri) {
                server.analyze(&uri);
            } else {
                server.notified("textDocument/didOpen", &json!({ "textDocument": { "uri": uri, "text": "select 1" } }));
            }
            let place = PlaceId { root: root.into(), generation: 0 };
            server.from_worker(Event::Located { uri, dir: dir.into(), epoch: server.next_epoch, place, dialect: Some(Dialect::Sqlite) });
        };
        resolve(&mut server, "/app/a", "/app");
        resolve(&mut server, "/app/b", "/app");
        resolve(&mut server, "/app/a", "/app/a");
        assert!(server.pending.contains_key("file:///app/b/q.sql"));
        resolve(&mut server, "/app/b", "/app/b");
        assert!(server.pending.is_empty());

        // A nested directory looked up before its enclosing one moved can still
        // name the parent.
        resolve(&mut server, "/app/a/sub", "/app");
        resolve(&mut server, "/app/a", "/app/a");
        resolve(&mut server, "/app/b", "/app/b");
        assert!(server.pending.is_empty());

        // Restoring a package's .env can change its generation without changing
        // its last recorded root. The nested file no longer inherits /app.
        let uri = "file:///app/a/q.sql";
        server.analyze(uri);
        let place = PlaceId { root: "/app/a".into(), generation: 1 };
        server.from_worker(Event::Located { uri: uri.into(), dir: "/app/a".into(), epoch: server.next_epoch, place, dialect: Some(Dialect::Sqlite) });
        assert!(server.pending.contains_key("file:///app/a/sub/q.sql"));
    }

    #[test]
    fn late_replies_cannot_replace_the_new_projects_answers() {
        let mut server = Server::new(mpsc::channel().0, Pool::new(mpsc::channel().0), Pool::new(mpsc::channel().0));
        let uri = "file:///app/q.sql".to_string();
        server.notified("textDocument/didOpen", &json!({ "textDocument": { "uri": uri, "text": "select 1" } }));
        let first = PlaceId { root: "/app".into(), generation: 0 };
        let next = PlaceId { root: "/app".into(), generation: 1 };
        let other = PlaceId { root: "/".into(), generation: 1 };
        let locate = |server: &mut Server, place: &PlaceId| {
            server.analyze(&uri);
            server.from_worker(Event::Located { uri: uri.clone(), dir: "/app".into(), epoch: server.next_epoch, place: place.clone(), dialect: Some(Dialect::Sqlite) });
            let AnalyzeJob::Statement { epoch, .. } = server.analyze.take().unwrap() else { panic!("expected a statement") };
            epoch
        };
        let analyzed = |place: &PlaceId, epoch, message| Event::Analyzed { uri: uri.clone(), place: place.clone(), epoch, analysis: None, found: vec![json!(message)] };
        let read = |place: &PlaceId, name: &str| Event::Read {
            place: place.clone(),
            tables: vec![Table { schema: "main".into(), rank: Some(0), name: name.into(), key: name.into(), columns: Vec::new() }],
            reserved: vec![name.into()],
        };
        let created = |place: &PlaceId, name: &str| Event::Created {
            place: place.clone(),
            created: vec![("schema.sql".into(), Created { schema: None, key: name.into(), at: (0, 1), columns: Vec::new() })],
        };
        let old = locate(&mut server, &first);
        server.from_worker(read(&first, "users"));
        server.from_worker(created(&first, "users"));
        server.from_worker(analyzed(&first, old, "old"));
        let current = locate(&mut server, &next);
        let known = server.places.get(&next).unwrap();
        assert!(known.reading && known.tables.is_empty() && known.created.is_empty() && !known.reserved.contains("users"));
        assert!(server.docs[&uri].found.is_empty());
        server.from_worker(read(&next, "orders"));
        server.from_worker(created(&next, "orders"));
        server.from_worker(analyzed(&next, current, "current"));
        server.from_worker(read(&first, "users"));
        server.from_worker(created(&first, "users"));
        server.from_worker(analyzed(&first, old, "late"));
        for statement in [None, Some((uri.clone(), old))] {
            server.from_worker(Event::Unavailable { place: first.clone(), why: "late".into(), lost: true, statement });
        }
        let known = server.places.get(&next).unwrap();
        assert_eq!(known.tables[0].name, "orders");
        assert_eq!(known.created[0].1.key, "orders");
        assert!(known.reserved.contains("orders") && !known.reserved.contains("users"));
        assert!(known.said_by_read.is_none() && known.said_by_analysis.is_none());
        assert_eq!(server.docs[&uri].found, [json!("current")]);
        assert!(server.retrying.is_empty() && server.pending.is_empty());

        // Both roots still exist and have the same generation. Neither the old
        // root nor an earlier submission at the new root may answer for this file.
        let earlier = locate(&mut server, &other);
        let latest = locate(&mut server, &other);
        server.from_worker(analyzed(&other, latest, "latest"));
        for (place, epoch) in [(next, current), (other, earlier)] {
            server.from_worker(analyzed(&place, epoch, "late"));
            server.from_worker(Event::Unavailable { place, why: "late".into(), lost: true, statement: Some((uri.clone(), epoch)) });
        }
        assert_eq!(server.docs[&uri].found, [json!("latest")]);
        assert!(server.retrying.is_empty() && server.pending.is_empty());
    }

    #[test]
    fn a_group_takes_only_statements_sent_before_its_first_was_taken() {
        let mut group = Some(Group::new(Turn { sent: 1, newest: 9 }, String::new()));
        for sent in 2..=9 {
            assert!(Group::join(&mut group, Turn { sent, newest: 12 }));
        }
        // One sent after the group's first was taken reads afresh, an edit made since among them.
        assert!(!Group::join(&mut group, Turn { sent: 10, newest: 12 }) && group.is_none());
    }

    #[test]
    fn every_dialect_is_listed_where_users_pick_one() {
        let names: Vec<&str> = super::DIALECTS.iter().map(|(n, _)| *n).collect();
        let synopsis = super::USAGE.split("\n\n").next().unwrap().split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(synopsis, format!("Usage: reylo lsp [--dialect {}] [--allow-url-command]", names.join(" | ")));
        let manifest: serde_json::Value = serde_json::from_str(include_str!("../../../../editors/vscode/package.json")).unwrap();
        let listed: Vec<&str> = manifest["contributes"]["configuration"]["properties"]["reylo.dialect"]["enum"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert_eq!(listed, [&[""][..], &names].concat(), "editors/vscode/package.json's reylo.dialect");
    }

    #[test]
    fn a_comment_is_read_as_its_dialect_reads_it() {
        let inside = |d: Dialect, text: &str| in_comment(d, text, 0, text.len());
        assert!(inside(Dialect::ClickHouse, "SELECT 1 // a"));
        assert!(!inside(Dialect::Postgres, "select 1 // a"));
        // MySQL's `--x` is two minus signs; a Postgres block comment nests.
        assert!(!inside(Dialect::Mysql, "select 1 --x"));
        assert!(inside(Dialect::Mysql, "select 1 -- x"));
        assert!(inside(Dialect::Postgres, "select 1 /* a /* b */ c"));
        assert!(!inside(Dialect::Sqlite, "select 1 /* a /* b */ c"));
        // A Postgres line comment ends at a carriage return, elsewhere at the line feed.
        assert!(!inside(Dialect::Postgres, "select 1 -- a\rx"));
        assert!(inside(Dialect::Sqlite, "select 1 -- a\rx"));
        assert!(inside(Dialect::SqlServer, "select 1 -- a"));
    }

    #[test]
    fn reads_mysql_under_the_sql_mode_that_finds_the_least_wrong() {
        assert!(Reading::of(Dialect::Mysql, "select \"a\" from \"t\"").errors.is_empty());
        assert!(Reading::of(Dialect::Mysql, "select 'a\\', 'b'").errors.is_empty());
        assert!(Reading::of(Dialect::Mysql, "SELECT COUNT (*) FROM t").errors.is_empty());
        assert!(Reading::of(Dialect::Mysql, "SET SESSION sql_mode = '';\nSELECT \"a\" \"b\" \"c\";\nSET SESSION sql_mode = 'ANSI_QUOTES';\nSELECT \"i\" FROM (SELECT 1 AS i) AS \"t\";").errors.is_empty());
        for text in ["select \"a\" from \"t\";\nselect from where", "select 'a\\';\nselect from where;"] {
            let errors = Reading::of(Dialect::Mysql, text).errors;
            assert_eq!(errors.len(), 1, "{text}: {errors:?}");
            assert!(errors[0].0 as usize >= text.find("select from").unwrap(), "{text}: {errors:?}");
        }
    }

    #[test]
    fn reads_a_framed_message_past_other_headers() {
        let body = r#"{"id":1}"#;
        let framed = format!("Content-Type: application/vscode-jsonrpc\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let mut input = std::io::Cursor::new(framed.into_bytes());
        assert_eq!(read_message(&mut input), Some(Ok(json!({ "id": 1 }))));
        assert_eq!(read_message(&mut input), None);
    }

    #[test]
    fn refuses_a_length_it_wont_allocate_and_reports_what_isnt_json() {
        let mut huge = std::io::Cursor::new(b"Content-Length: 999999999999999\r\n\r\n".to_vec());
        assert_eq!(read_message(&mut huge), None);
        let mut broken = std::io::Cursor::new(b"Content-Length: 2\r\n\r\n{]".to_vec());
        assert_eq!(read_message(&mut broken), Some(Err(())));
    }

    #[test]
    fn reads_file_uris_both_ways() {
        let path = path_of("file:///tmp/a%20b/caf%C3%A9.sql").unwrap();
        assert_eq!(path, PathBuf::from("/tmp/a b/café.sql"));
        assert_eq!(uri_of(&path), "file:///tmp/a%20b/caf%C3%A9.sql");
        assert_eq!(path_of("untitled:Untitled-1"), None);
    }

    #[test]
    fn a_diagnostic_leaves_its_code_to_the_code_field() {
        assert_eq!(without_code("column u.nmae does not exist (42703)", "42703"), "column u.nmae does not exist");
        assert_eq!(without_code("Unknown column 'nmae' in 'field list' (ER_BAD_FIELD_ERROR)", "1054"), "Unknown column 'nmae' in 'field list'");
        assert_eq!(without_code("Unknown expression identifier `nmae` in scope SELECT nmae FROM users. (UNKNOWN_IDENTIFIER)", "47"), "Unknown expression identifier `nmae` in scope SELECT nmae FROM users.");
        // Parentheses that name no code stay.
        assert_eq!(without_code("syntax error at or near \")\" (at the end)", "42601"), "syntax error at or near \")\" (at the end)");
        assert_eq!(without_code("function f(integer) does not exist (x)", "42883"), "function f(integer) does not exist (x)");
    }

    #[test]
    fn quotes_a_name_only_where_the_dialect_needs_it() {
        for (dialect, name, written) in [(Dialect::Postgres, "users", "users"), (Dialect::Postgres, "camelCase", "\"camelCase\""), (Dialect::Postgres, "two words", "\"two words\""), (Dialect::Postgres, "order", "\"order\""), (Dialect::Postgres, "user", "\"user\""), (Dialect::Postgres, "table", "\"table\""), (Dialect::Sqlite, "index", "\"index\""), (Dialect::Sqlite, "name", "name"), (Dialect::Mysql, "camelCase", "camelCase"), (Dialect::Mysql, "two words", "`two words`"), (Dialect::Mysql, "a`b\\c", "`a``b\\c`"), (Dialect::ClickHouse, "two words", "`two words`"), (Dialect::ClickHouse, "a`b\\c", "`a\\`b\\\\c`"), (Dialect::SqlServer, "a]b", "[a]]b]")] {
            assert_eq!(quoted(&Place::new(dialect), name), written);
        }
    }
}
