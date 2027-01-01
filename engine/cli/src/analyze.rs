//! `reylo analyze`: each statement's type descriptor (spec/index.ts), read from the database the
//! project names, as the type check reads it: JSON by default, laid out compactly in a terminal and
//! one line per statement otherwise; or a YAML document per statement, the statement's TypeScript
//! types, or its Rust module for sqlx.

use reylo_engine::project::{self, Project};
use reylo_engine::scans::Report;
use reylo_engine_core::api::{utf16_offset, Analysis};
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::types::{Cardinality, DialectVersion, Diagnostic, Kind, ResultRows, StatementDescriptor};
use reylo_engine::Failure;
use reylo_migrate::terminal::Stream;
use crate::problems;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "Usage: reylo analyze <file.sql | directory | 'glob' | -> ... [--url <url>]
                     [--format <format>]
       reylo analyze --sql <statement> [--url <url>] [--format <format>]

Prints what Reylo infers for each statement, as JSON by default, with the file
it was read from when there are several. In a terminal each object takes one
line where it fits; otherwise each statement takes one line. Each diagnostic
also goes to standard error, laid out as tsc prints an error: its place and
message, then the numbered line of SQL with ~ under the place.

A directory is searched for .sql files, skipping node_modules, dist, build, out,
target, coverage, hidden directories and what git ignores (unless git ignores
the directory itself). A glob in quotes, as 'src/**/*.sql', is expanded by
Reylo, and - reads one statement from standard input.

Formats:
  json                      The type descriptor, the default
  yaml                      The type descriptor, a YAML document per statement
  typescript                Its parameters and what .run() resolves to, as
                            TypeScript types
  rust                      Its module for sqlx, as reylo generate:rust-sqlx
                            writes it

The database is --url; else, under reylo migrate deploy --dry-run -- <command>,
its shadow database; else the project file's direct_url; else DATABASE_URL from
the environment or the .env files. A relative SQLite path in --url is read from
the working directory, one in the project's URL from the project's root. A
statement Reylo can't analyze prints one diagnostic saying why. Exits with 1
when any statement has a diagnostic, and with 2 when the database can't be
reached or the statements can't be read.";


/// How standard output writes each statement.
#[derive(Clone, Copy, PartialEq)]
enum Format {
    /// Its descriptor as JSON: laid out compactly in a terminal, a blank line between two
    /// ([`crate::compact_json`]), and one line each where standard output is a pipe or a file.
    Json,
    /// Its descriptor as a YAML document, `---` between two ([`crate::yaml`]).
    Yaml,
    /// Its parameters and what `.run()` resolves to ([`crate::typescript`]).
    TypeScript,
    /// Its module for sqlx, as `reylo generate:rust-sqlx` writes it.
    Rust,
    /// Its descriptor and what the descriptor leaves out ([`casts`], [`lists`], [`bind_lengths`] and [`cast_types`]), a line each, for a generator of
    /// Reylo's own that is no part of this program (`go/`, which runs the binary of its own version), read as the
    /// built-in generators read one ([`for_a_generator`]). The help doesn't list it, and it changes with them.
    Generator,
}

/// Where standard output goes, and the working directory, which a statement of no file takes the
/// Rust crate of.
struct Settings {
    cwd: PathBuf,
    terminal: bool,
}

/// One statement to analyze, and the file it was read from.
#[derive(Clone)]
pub(crate) struct Input {
    /// The file as messages and the output name it.
    pub(crate) file: Option<String>,
    /// The file on disk, whose Rust crate its module is for.
    pub(crate) path: Option<PathBuf>,
    pub(crate) sql: String,
    /// Its project's database, of the run's [`Target::databases`].
    pub(crate) database: usize,
}

/// What a run carries from one request to the next on SQLite: a connection to the file, for a
/// short window of statements ([`reylo_engine::sqlite::Lease`]). The other databases' sessions
/// hold a connection of their own, and leave it untouched.
pub(crate) use reylo_engine::sqlite::Lease;

/// One database's statements, over one connection.
pub(crate) enum Session {
    Postgres(reylo_engine::postgres::Session),
    Mysql(reylo_engine::mysql::Session),
    Sqlite(reylo_engine::sqlite::Session),
    Sqlserver(reylo_engine::sqlserver::Session),
    Clickhouse(reylo_engine::clickhouse::Session),
}

impl Session {
    /// `base` is the directory a relative SQLite path is read from, and `app` the package whose
    /// `package.json` names the SQLite engines the app runs ([`project::sqlite_engines`]).
    pub(crate) async fn open(dialect: Dialect, url: &str, base: &Path, app: &Path) -> Result<Session, Failure> {
        Ok(match dialect {
            Dialect::Postgres => Session::Postgres(reylo_engine::postgres::Session::open(url).await?),
            Dialect::Mysql => Session::Mysql(reylo_engine::mysql::Session::open(url).await?),
            Dialect::Clickhouse => Session::Clickhouse(reylo_engine::clickhouse::Session::open(url)?),
            Dialect::Sqlserver => Session::Sqlserver(reylo_engine::sqlserver::Session::open(url).await?),
            Dialect::Sqlite => Session::Sqlite(reylo_engine::sqlite::Session::open(&project::sqlite_target(url, base).map_err(|why| Failure::Error(format!("Cannot read the SQLite URL {url}: {why}.")))?, app)?),
        })
    }

    pub(crate) fn version(&self) -> &str {
        match self {
            Session::Postgres(s) => &s.version,
            Session::Mysql(s) => &s.version,
            Session::Sqlite(s) => &s.version,
            Session::Sqlserver(s) => &s.version,
            Session::Clickhouse(s) => &s.version,
        }
    }

    /// Drops what the session remembers of the schema.
    pub(crate) fn forget(&mut self) {
        match self {
            Session::Postgres(s) => s.forget(),
            Session::Mysql(s) => s.forget(),
            Session::Sqlite(s) => s.forget(),
            Session::Clickhouse(s) => s.forget(),
            Session::Sqlserver(s) => s.forget(),
        }
    }

    /// Has the server give up on a lock after `seconds`. SQLite's analysis takes none.
    /// Sets the session up for text an editor sends on its own: giving up on a lock after `seconds`, and read-only where parsing a statement can run code, as on Postgres. A SQLite file is opened read-only already, and ClickHouse's HTTP interface keeps no session: its description of a statement takes no lock and writes nothing.
    pub(crate) async fn for_an_editor(&mut self, seconds: u32) -> Result<(), String> {
        match self {
            Session::Postgres(s) => s.for_an_editor(seconds).await,
            Session::Mysql(s) => s.for_an_editor(seconds).await,
            Session::Sqlite(_) | Session::Clickhouse(_) => Ok(()),
            Session::Sqlserver(s) => s.for_an_editor(seconds).await,
        }
    }

    pub(crate) async fn analyze(&mut self, sql: &str) -> Result<Analysis, Failure> {
        match self {
            Session::Postgres(s) => s.analyze(sql).await,
            Session::Mysql(s) => s.analyze(sql).await,
            Session::Sqlite(s) => s.analyze(sql),
            Session::Sqlserver(s) => s.analyze(sql).await,
            Session::Clickhouse(s) => s.analyze(sql),
        }
    }

    /// The tables the statement `sql`, analyzed as `analysis`, reads every row of where an index
    /// could narrow the read ([`reylo_engine::scans`]). ClickHouse reports none: its one index is
    /// the sort key a table's parts are stored in, and reading every part is the ordinary plan of an
    /// analytic query there, not a missing index. SQL Server's plans aren't read yet ([`crate::lint`]
    /// says so). SQLite reads the file through `lease`'s connection ([`Lease`]).
    pub(crate) async fn scans(&mut self, sql: &str, analysis: &Analysis, lease: &mut Lease) -> Result<Report, Failure> {
        match self {
            Session::Postgres(s) => s.scan_report(sql, analysis, None).await,
            Session::Mysql(s) => s.scans(analysis).await.map(Report::from),
            Session::Sqlite(s) => lease.scan_report(s, analysis),
            Session::Clickhouse(_) | Session::Sqlserver(_) => Ok(Default::default()),
        }
    }

    /// What shows that nothing the session reads has changed, where the database gives one: Postgres
    /// alone does ([`reylo_engine::postgres::Session::witness`]). A witness stands only for what is
    /// read after it: one read later that is the same says nothing changed between the two. The
    /// editor reads one before a group of statements shares what they read.
    pub(crate) async fn witness(&mut self) -> Option<String> {
        match self {
            Session::Postgres(s) => s.witness().await,
            _ => None,
        }
    }

    /// The schema's fingerprint; SQLite reads the file through `lease`'s connection ([`Lease`]).
    pub(crate) async fn schema(&mut self, lease: &mut Lease) -> Result<reylo_engine::Schema, Failure> {
        match self {
            Session::Postgres(s) => s.schema_now().await,
            Session::Mysql(s) => s.schema().await,
            Session::Sqlite(s) => lease.schema(s),
            Session::Sqlserver(s) => s.schema().await,
            Session::Clickhouse(s) => s.schema(),
        }
    }

    /// Analyzes `sql` against `label`, returning `(analysis, kept, after, again)` for cache safety.
    /// SQLite reads the file through `lease`'s connection ([`Lease`]).
    pub(crate) async fn analyze_for(&mut self, sql: &str, label: Option<&str>, lease: &mut Lease) -> Result<(Analysis, bool, Option<String>, bool), Failure> {
        match self {
            Session::Clickhouse(s) => s.analyze_for(sql, label),
            Session::Sqlite(s) => Ok((lease.analyze(s, sql)?, true, None, true)),
            other => Ok((other.analyze(sql).await?, true, None, true)),
        }
    }
}

pub fn run(args: &[String]) -> i32 {
    let mut url: Option<String> = None;
    let mut sql: Option<String> = None;
    let mut format = Format::Json;
    let mut paths: Vec<String> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return 0;
            }
            "--url" | "--sql" | "--format" => match rest.next() {
                Some(value) if arg == "--url" => url = Some(value.clone()),
                Some(value) if arg == "--sql" => sql = Some(value.clone()),
                Some(value) => match format_of(value) {
                    Some(given) => format = given,
                    None => return usage(&format!("--format takes json, yaml, typescript or rust, not {value}")),
                },
                None => return usage(&format!("{arg} takes a value")),
            },
            _ if arg.starts_with("--url=") => url = Some(arg["--url=".len()..].to_string()),
            _ if arg.starts_with("--sql=") => sql = Some(arg["--sql=".len()..].to_string()),
            _ if arg.starts_with("--format=") => match format_of(&arg["--format=".len()..]) {
                Some(given) => format = given,
                None => return usage(&format!("--format takes json, yaml, typescript or rust, not {}", &arg["--format=".len()..])),
            },
            _ if arg.starts_with('-') && arg != "-" => return usage(&format!("unknown option {arg}")),
            _ => paths.push(arg.clone()),
        }
    }
    if sql.is_none() && paths.is_empty() {
        return usage("name a .sql file, a directory, - for standard input, or --sql");
    }
    if format == Format::Generator {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
        return runtime.block_on(for_a_generator(&paths, url));
    }
    let target = match Target::read("analyze", sql, &paths, url) {
        Ok(target) => target,
        Err(message) => return fail(&message),
    };
    // The Rust crate types the statements of the databases sqlx has a driver for.
    if format == Format::Rust {
        for database in &target.databases {
            if let Err(why) = reylo_build::Dialect::of_engine(database.dialect) {
                return fail(&format!("Cannot print a Rust module for {}: {why}. Its types print with --format typescript.", database.dialect.title()));
            }
        }
    }
    let settings = Settings { cwd: target.cwd.clone(), terminal: std::io::stdout().is_terminal() };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    runtime.block_on(analyze_all(&target, format, &settings))
}

/// What a command that reads statements reads: each statement, and the project it is read with and
/// the database that project names, as `reylo analyze` and `reylo lint` find them. A file's project
/// is its own directory's, as the type check, a build and `reylo generate:typescript` find it, so a
/// workspace's package is read with its own from the workspace's root too; a statement of no file
/// takes the working directory's.
pub(crate) struct Target {
    pub(crate) databases: Vec<Database>,
    pub(crate) inputs: Vec<Input>,
    /// Each directory a statement was read from, and its project's database.
    dirs: Vec<(PathBuf, usize)>,
    /// Each project file read, or where one would be made, and the env files it reads, its
    /// database's URL read or not: what a watch looks at to read the projects again.
    pub(crate) project_files: Vec<PathBuf>,
    /// The database `--url` names in place of each project's.
    url: Option<String>,
    pub(crate) cwd: PathBuf,
}

/// One project, and the database it names.
pub(crate) struct Database {
    pub(crate) project: Project,
    key: SessionKey,
    /// Whether `--url` gave the URL.
    pub(crate) given: bool,
    pub(crate) dialect: Dialect,
    /// The directory a relative SQLite path in the URL is read from.
    pub(crate) base: PathBuf,
}

impl Target {
    /// The statements `sql` and `paths` name, from the working directory, each with its project and
    /// the database `url` names, else the project's; `command` names the command in a notice.
    pub(crate) fn read(command: &str, sql: Option<String>, paths: &[String], url: Option<String>) -> Result<Target, String> {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut inputs: Vec<Input> = sql.map(|sql| Input { file: None, path: None, sql, database: 0 }).into_iter().collect();
        let (found, ignored) = files(paths, &cwd)?;
        inputs.extend(found);
        if inputs.is_empty() {
            return Err(reylo_build::files::none_found(paths, &ignored, &cwd));
        }
        let mut target = Target::new(url, cwd);
        target.add(inputs)?;
        for database in &target.databases {
            if let Some(notice) = database.project.notice() {
                eprintln!("reylo {command}: {notice}");
            }
        }
        Ok(target)
    }

    /// No statements yet, from the working directory `cwd`, with the database `url` names, else each project's.
    pub(crate) fn new(url: Option<String>, cwd: PathBuf) -> Target {
        Target { databases: Vec::new(), inputs: Vec::new(), dirs: Vec::new(), project_files: Vec::new(), url, cwd }
    }

    /// Adds the statements `inputs`, each with its project's database: a project is read once for
    /// each directory, and a database once for each project.
    pub(crate) fn add(&mut self, inputs: Vec<Input>) -> Result<(), String> {
        for mut input in inputs {
            let dir = input.path.as_deref().and_then(Path::parent).unwrap_or(&self.cwd).to_path_buf();
            input.database = match self.dirs.iter().find(|(d, _)| *d == dir) {
                Some(&(_, at)) => at,
                None => {
                    let project = project_from(&dir, &self.cwd)?;
                    let file = match &project.file {
                        Some(file) => vec![file.clone()],
                        None => vec![project.root.join(".reylo.yaml"), project.root.join(".reylo.yml")],
                    };
                    for path in file.into_iter().chain(project.env_files().iter().cloned()).chain(project.markers().iter().cloned()) {
                        if !self.project_files.contains(&path) {
                            self.project_files.push(path);
                        }
                    }
                    let at = match self.databases.iter().position(|d| d.project.root == project.root && d.project.file == project.file && d.project.package == project.package) {
                        Some(at) => at,
                        None => {
                            self.databases.push(Database::of(project, self.url.clone(), &self.cwd)?);
                            self.databases.len() - 1
                        }
                    };
                    self.dirs.push((dir, at));
                    at
                }
            };
            self.inputs.push(input);
        }
        Ok(())
    }

    /// The statements `inputs` of one project, whose database this is, from the working directory `cwd`.
    pub(crate) fn of_one(database: Database, inputs: Vec<Input>, cwd: PathBuf) -> Target {
        Target { databases: vec![database], inputs, dirs: Vec::new(), project_files: Vec::new(), url: None, cwd }
    }

    /// Its projects and their databases, with no statements, for the statements read again.
    pub(crate) fn emptied(self) -> Target {
        Target { inputs: Vec::new(), ..self }
    }

    /// The database of `input`'s project.
    pub(crate) fn database(&self, input: &Input) -> &Database {
        &self.databases[input.database]
    }
}

impl Database {
    /// The project `project` and its database, which `url` names, else the project's.
    pub(crate) fn of(project: Project, url: Option<String>, cwd: &Path) -> Result<Database, String> {
        let given = url.is_some();
        let (url, source) = match url.map(|url| Ok(Some((url, "--url".to_string())))).unwrap_or_else(|| project.analysis_url()) {
            Ok(Some((url, source))) if !url.is_empty() => (url, source),
            Ok(_) => return Err(project.missing_url()),
            Err(message) => return Err(message),
        };
        let Some(dialect) = project::dialect_of(&url) else {
            return Err(format!("Cannot tell the database from the URL ({source}): reylo reads postgres://, postgresql://, mysql://, sqlserver://, file: and sqlite: URLs, SQL Server's ADO.NET connection strings (Server=…;Database=…), and for ClickHouse clickhouse+http:// or clickhouse+https://, the URL of its HTTP interface."));
        };
        // A relative SQLite path in a URL typed on the command line is the shell's, from the working
        // directory; one in the project's URL is from the project's root, as the type check reads it.
        let base = if given { cwd.to_path_buf() } else { project.root.clone() };
        if dialect == Dialect::Sqlite {
            if let Err(why) = project::sqlite_path(&url, &base) {
                return Err(format!("Cannot read the SQLite URL {url} ({source}): {why}."));
            }
        }
        let key = SessionKey::new(url, dialect, &base, &project, given);
        Ok(Database { project, key, given, dialect, base })
    }

    pub(crate) fn url(&self) -> &str {
        &self.key.url
    }

    /// A session on the database. A command in `direct_url` that makes a short-lived token is run
    /// again once the token is refused, as the type check runs it again.
    pub(crate) async fn open(&self) -> Result<Session, String> {
        match Session::open(self.dialect, &self.key.url, &self.base, &self.project.package).await {
            Ok(session) => Ok(session),
            Err(Failure::Refused(_)) if !self.given && self.project.url_runs_command() => match self.project.analysis_url() {
                Ok(Some((fresh, _))) => Session::open(self.dialect, &fresh, &self.base, &self.project.package).await.map_err(|f| f.to_string()),
                Ok(None) => Err(self.project.missing_url()),
                Err(message) => Err(message),
            },
            Err(failure) => Err(failure.to_string()),
        }
    }
}

/// A server session depends on the whole URL, not which directory a query came from. SQLite
/// also resolves a file against a base and checks the package's drivers. Keep a command's URL
/// local to its project too: on refusal it can be replaced by a fresh one from that command.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SessionKey {
    url: String,
    local: Option<(PathBuf, PathBuf)>,
}

impl SessionKey {
    pub(crate) fn new(url: String, dialect: Dialect, base: &Path, project: &Project, given: bool) -> Self {
        let local = dialect == Dialect::Sqlite || (!given && project.url_runs_command());
        Self { url, local: local.then(|| (base.to_path_buf(), project.package.clone())) }
    }
}

/// Each command reads one statement or window at a time. Keep a few recent sessions for
/// interleaved projects, closing the oldest before opening another even on a long-running watch.
pub(crate) struct Sessions<T = Result<Session, String>>(Vec<(SessionKey, T)>);

impl<T> Default for Sessions<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Sessions<T> {
    pub(crate) async fn get_or_open(&mut self, key: &SessionKey, open: impl std::future::Future<Output = T>) -> &mut T {
        if let Some(i) = self.0.iter().position(|(k, _)| k == key) {
            self.0[i..].rotate_left(1);
        } else {
            if self.0.len() == 4 {
                self.0.remove(0);
            }
            self.0.push((key.clone(), open.await));
        }
        &mut self.0.last_mut().unwrap().1
    }

    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.0.iter_mut().map(|(_, value)| value)
    }
}

impl Sessions {
    pub(crate) async fn of(&mut self, database: &Database) -> Result<&mut Session, String> {
        self.get_or_open(&database.key, database.open()).await.as_mut().map_err(|e| e.clone())
    }

    /// Drops what each session remembers of the schema.
    pub(crate) fn forget(&mut self) {
        for session in self.values_mut().flatten() {
            session.forget();
        }
    }
}

/// The project of the directory `dir`, its paths said from the working directory `cwd`, with the
/// environment read as Node reads it: a variable that is not UTF-8 lossily, rather than refused.
fn project_from(dir: &Path, cwd: &Path) -> Result<Project, String> {
    let env: HashMap<String, String> = std::env::vars_os().map(|(name, value)| (name.to_string_lossy().into_owned(), value.to_string_lossy().into_owned())).collect();
    Project::resolve_from(dir, cwd, env)
}

/// The JSON Schemas each JSON parameter's cast writes, by the parameter's name: its own, or each member's that
/// has one, under its name. The run time checks a value against them and fills in their defaults. A schema is any
/// JSON, `false` included, so a cast that writes none has no entry. A column's CHECK is none of them.
fn casts(analysis: &reylo_engine_core::api::Analysis) -> Map<String, Value> {
    let mut out = Map::new();
    for param in &analysis.params {
        let mut of: Vec<Value> = param.schema.iter().map(|schema| serde_json::json!({ "schema": schema })).collect();
        let rows = match &param.ty.kind {
            Kind::Array(array) => &array.element.ty.kind,
            row => row,
        };
        if let Kind::Struct(row) = rows {
            let members = row.fields.iter().zip(&param.members).filter_map(|(field, member)| Some((&field.name, member.schema.as_ref()?)));
            of.extend(members.map(|(name, schema)| serde_json::json!({ "member": name, "schema": schema })));
        }
        if !of.is_empty() {
            out.insert(param.name.clone(), Value::Array(of));
        }
    }
    out
}

/// The lists of a MySQL insert of a row parameter's rows, by its name, each with an entry for each member: a call
/// that leaves members out runs the statement written again without theirs, since their columns' defaults are
/// copied into no MySQL statement.
fn lists(analysis: &reylo_engine_core::api::Analysis) -> Map<String, Value> {
    analysis.structured.iter().filter(|info| !info.lists.is_empty()).map(|info| (info.name.clone(), serde_json::json!(info.lists))).collect()
}

/// The SQL Server length each parameter is declared with where a wider one could change a result
/// (`Param::bind_length`), by its name.
fn bind_lengths(analysis: &reylo_engine_core::api::Analysis) -> Map<String, Value> {
    analysis.params.iter().filter_map(|param| Some((param.name.clone(), param.bind_length?.into()))).collect()
}

/// The type each parameter's cast writes where Reylo expands the cast (`Param::cast`), by its name.
fn cast_types(analysis: &reylo_engine_core::api::Analysis) -> Map<String, Value> {
    analysis.params.iter().filter_map(|param| Some((param.name.clone(), param.cast.clone()?.into()))).collect()
}

fn format_of(name: &str) -> Option<Format> {
    match name {
        "json" => Some(Format::Json),
        "yaml" => Some(Format::Yaml),
        "typescript" => Some(Format::TypeScript),
        "rust" => Some(Format::Rust),
        "generator" => Some(Format::Generator),
        _ => None,
    }
}

async fn analyze_all(target: &Target, format: Format, settings: &Settings) -> i32 {
    let mut sessions = Sessions::default();
    let mut window = Window::default();
    let mut flagged = false;
    // Whether a statement is printed yet, which the next one is set apart from.
    let mut shown = false;
    // Its problems go to standard error, whichever format standard output holds. Where a person
    // reads both on one terminal, each is set apart from the other too.
    let mut reported = problems::Report::new(Stream::Stderr);
    let together = settings.terminal && std::io::stderr().is_terminal();
    // The Rust crates' features, read once for each crate.
    let mut crates = std::collections::BTreeMap::new();
    // A run of one statement prints it alone, since the caller named its file; a run of several
    // names each one's file, which tells them apart.
    let several = target.inputs.len() > 1;
    for (at, input) in target.inputs.iter().enumerate() {
        let database = target.database(input);
        let (dialect, project) = (database.dialect, &database.project);
        let session = match sessions.of(database).await {
            Ok(session) => session,
            Err(message) => return fail(&message),
        };
        let version = DialectVersion { name: dialect.name().to_string(), version: session.version().to_string() };
        let (mut descriptor, analysis) = match window.check(session, target, at, &version).await {
            Ok(checked) => checked,
            Err(failure) => return fail(&failed(input, &failure)),
        };
        // A table the statement reads whole, where an index could narrow the read, is a warning on
        // standard error, which fails nothing (`reylo lint` fails on it). A plan that fails says
        // nothing, and stops nothing: the next analysis finds a lost connection.
        if let Some(analysis) = analysis.as_ref().filter(|_| descriptor.diagnostics.is_empty()) {
            if let Ok(planned) = window.scans(session, &input.sql, analysis).await {
                reported.problems(input.file.as_deref(), &input.sql, crate::scans::problems(dialect, &input.sql, &planned.scans));
                if let Some(capabilities) = descriptor.capabilities.as_mut().filter(|_| reylo_engine::scans::reads_all(analysis)) {
                    capabilities.reads = planned.reads;
                }
            }
        }
        // The analysis, for the formats that read more than the descriptor; none where the engine
        // could not analyze the statement.
        let analyzed = analysis.filter(|_| matches!(format, Format::TypeScript | Format::Rust)).and_then(|analysis| serde_json::to_value(&analysis).ok());
        flagged |= !descriptor.diagnostics.is_empty();
        reported.problems(input.file.as_deref(), &input.sql, problems::errors(&input.sql, &descriptor.diagnostics));
        // Two statements a person reads are a blank line apart; a pipe takes a line each.
        let gap = match format {
            Format::Json => shown && settings.terminal,
            Format::Yaml => false,
            Format::TypeScript | Format::Rust => shown,
            Format::Generator => unreachable!("printed by for_a_generator"),
        } || (together && reported.ends_in_problem());
        let file = input.file.as_deref().filter(|_| several);
        let header = file.map(|file| format!("// {file}\n")).unwrap_or_default();
        match format {
            Format::Json | Format::Yaml => {
                let mut line = Map::new();
                if let Some(file) = file {
                    line.insert("file".into(), Value::String(file.to_string()));
                }
                if let Ok(Value::Object(fields)) = serde_json::to_value(&descriptor) {
                    line.extend(fields);
                }
                let line = Value::Object(line);
                if gap {
                    println!();
                }
                if format == Format::Yaml {
                    if at > 0 {
                        println!("---");
                    }
                    print!("{}", crate::yaml::document(&line));
                } else {
                    println!("{}", if settings.terminal { crate::compact_json::compact(&line) } else { line.to_string() });
                }
                shown = true;
            }
            Format::Generator => unreachable!("printed by for_a_generator"),
            Format::TypeScript => {
                let printed = match &analyzed {
                    Some(analysis) => crate::typescript::printed(analysis, dialect, &project.config),
                    None => crate::typescript::Printed::unknown(),
                };
                if gap {
                    println!();
                }
                print!("{header}{}", printed.text());
                shown = true;
            }
            Format::Rust => {
                // A statement with a diagnostic has no module: what it says is on standard error.
                let Some(analysis) = analyzed.as_ref().filter(|_| descriptor.diagnostics.is_empty()) else { continue };
                // A database the crate types none of is refused before any statement is read.
                let Ok(rust_dialect) = reylo_build::Dialect::of_engine(dialect) else { unreachable!("refused above") };
                // The crate a file is in names the types its module may use, as for `reylo generate`;
                // a statement of no file takes the working directory's.
                let dir = input.path.as_deref().and_then(Path::parent).unwrap_or(&settings.cwd);
                let options = reylo_build::generate::options_for(dir, &mut crates);
                match reylo_build::generate::module_text(rust_dialect, options, &project.config, analysis) {
                    Ok(module) => {
                        if gap {
                            println!();
                        }
                        print!("{header}{module}");
                        shown = true;
                    }
                    Err(message) => {
                        flagged = true;
                        eprintln!("{}: {message}", input.file.as_deref().unwrap_or("<statement>"));
                    }
                }
            }
        }
        if together {
            reported.interrupted();
        }
    }
    i32::from(flagged)
}

/// Prints each statement's line for a generator that is no part of this program ([`Format::Generator`]). A
/// statement is read as the built-in generators read one ([`crate::generate::read`]): from `reylo/.cache/` where
/// it holds the analysis, with `REYLO_OFFLINE` and `REYLO_REQUIRE_LIVE` meaning what they do there.
async fn for_a_generator(paths: &[String], url: Option<String>) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let read = url.map(|url| crate::generate::named_url(&url, &cwd)).transpose().and_then(|url| Ok((url, files(paths, &cwd)?.0)));
    let (url, inputs) = match read {
        Ok(read) => read,
        Err(message) => {
            eprintln!("reylo generate:go: {message} (reylo generate:go --help)");
            return 2;
        }
    };
    let mut runner = crate::generate::Runner::new(cwd.clone(), url);
    let mut reported = problems::Report::new(Stream::Stderr);
    let (mut flagged, mut said) = (false, std::collections::HashSet::new());
    for input in &inputs {
        let (Some(file), Some(path)) = (&input.file, &input.path) else { return fail("a generator's statements are files") };
        let one = crate::generate::read(&mut runner, |_| Ok(()), path, &cwd, |project, dialect, sql, analysis| {
            let Some(analysis) = crate::kept::loaded(analysis) else { return Err(vec![format!("{file}: cannot read its analysis")]) };
            let version = DialectVersion { name: dialect.name().to_string(), version: String::new() };
            let mut descriptor = descriptor(&sql, &analysis, version, dialect, Some(project));
            if let Some(rest) = descriptor.sql.strip_prefix('\u{feff}') {
                // Blank space in the byte order mark's place, which no database reads, and each offset stays.
                descriptor.sql = format!("   {rest}");
            }
            Ok((sql, serde_json::json!({ "file": file, "descriptor": descriptor, "casts": casts(&analysis), "lists": lists(&analysis), "bind_lengths": bind_lengths(&analysis), "cast_types": cast_types(&analysis) }), descriptor.diagnostics))
        });
        match one.await {
            Ok((sql, line, diagnostics)) => {
                flagged |= !diagnostics.is_empty();
                reported.problems(Some(file), &sql, problems::errors(&sql, &diagnostics));
                println!("{line}");
            }
            Err(errors) => {
                flagged = true;
                // What stops every statement alike, as a URL that isn't set, is said once.
                for error in errors.iter().filter(|error| said.insert(error.strip_prefix(&format!("{file}: ")).unwrap_or(error).to_string())) {
                    reported.line(&format!("{} {error}", Stream::Stderr.paint("bold red", "✗")));
                }
            }
        }
    }
    if runner.unreachable { 2 } else { i32::from(flagged) }
}

/// Only adjacent inputs on the same session can share a window. A pass owns it, not the session:
/// a watch never carries pending output across a save. Postgres's plans still run one at a time,
/// in file order, each reading the catalog of the tables it reads at once, but of those no plan
/// before it in the window read (`reylo_engine::postgres::Session::scan_report`); SQLite's come
/// with the window, whose statements share a connection to the file where they can
/// (`reylo_engine::sqlite::Session::analyze_window_with_reports`).
#[derive(Default)]
pub(crate) struct Window {
    slots: std::vec::IntoIter<Option<Result<(Analysis, Option<Report>), Failure>>>,
    /// The plan the window made of the statement checked last, which [`Window::scans`] answers with.
    planned: Option<Report>,
    /// The catalog the window's Postgres plans read.
    known: reylo_engine::postgres::Known,
}

impl Window {
    pub(crate) async fn check(&mut self, session: &mut Session, target: &Target, at: usize, version: &DialectVersion) -> Result<(StatementDescriptor, Option<Analysis>), Failure> {
        let input = &target.inputs[at];
        let database = target.database(input);
        self.planned = None;
        if self.slots.len() == 0 {
            self.known = Default::default();
            let sql: Vec<_> = target.inputs[at..].iter().take(reylo_engine::WINDOW).take_while(|i| target.database(i).key == database.key).map(|i| i.sql.as_str()).collect();
            let slots: Vec<_> = match session {
                Session::Postgres(pg) if sql.len() > 1 => pg.analyze_window(&sql).await.into_iter().map(|slot| slot.map(|result| result.map(|analysis| (analysis, None)))).collect(),
                Session::Sqlite(sqlite) => sqlite.analyze_window_with_reports(&sql).into_iter().map(Some).collect(),
                _ => Vec::new(),
            };
            self.slots = slots.into_iter();
        }
        let result = match self.slots.next().flatten() {
            Some(result) => result.map(|(analysis, planned)| {
                self.planned = planned;
                analysis
            }),
            None => session.analyze(&input.sql).await,
        };
        checked(result, &input.sql, version, database.dialect, &database.project)
    }

    /// The plan of the statement checked last: the window's, where it made one, else the session's
    /// of `sql` ([`Session::scans`]).
    pub(crate) async fn scans(&mut self, session: &mut Session, sql: &str, analysis: &Analysis) -> Result<Report, Failure> {
        match (self.planned.take(), session) {
            (Some(planned), _) => Ok(planned),
            (None, Session::Postgres(pg)) => pg.scan_report(sql, analysis, Some(&mut self.known)).await,
            (None, session) => session.scans(sql, analysis, &mut Lease::default()).await,
        }
    }
}

/// One statement's descriptor, as `reylo analyze` prints it and `reylo lint` checks it, and the
/// engine's analysis of it, where the engine finished one. A statement the engine alone could not
/// analyze has one diagnostic over its whole text saying why, and the run goes on; the error is a
/// failure no later statement can be read past: the connection is gone, or never was the database's.
pub(crate) fn checked(result: Result<Analysis, Failure>, sql: &str, version: &DialectVersion, dialect: Dialect, project: &Project) -> Result<(StatementDescriptor, Option<Analysis>), Failure> {
    match result {
        Ok(analysis) => Ok((descriptor(sql, &analysis, version.clone(), dialect, Some(project)), Some(analysis))),
        Err(failure) if failure.unreachable() => Err(failure),
        Err(failure) => Ok((
            StatementDescriptor {
                schema: reylo_engine_core::types::SCHEMA.to_string(),
                dialect: version.clone(),
                sql: sql.to_string(),
                binds: None,
                kind: None,
                comment: None,
                params: Vec::new(),
                result: ResultRows::new(Cardinality::Many, Vec::new(), Vec::new(), Vec::new()),
                types: Default::default(),
                capabilities: None,
                diagnostics: vec![Diagnostic { message: failure.to_string(), start: 0, end: utf16_offset(sql, sql.len()), code: None }],
            },
            None,
        )),
    }
}

/// The descriptor of a statement the engine analyzed, with every diagnostic the type check
/// reports: the engine's own, and where it found none, each parameter nothing in the statement
/// types, unless the project allows them. `reylo analyze`, `reylo lint` and the language server
/// all read a statement's diagnostics here.
pub(crate) fn descriptor(sql: &str, analysis: &Analysis, version: DialectVersion, dialect: Dialect, project: Option<&Project>) -> StatementDescriptor {
    let mut descriptor = analysis.descriptor(sql, version);
    if let Some(project) = project.filter(|p| p.strict_params() && analysis.diagnostics.is_empty()) {
        descriptor.diagnostics.extend(untyped_params(sql, analysis, dialect, project));
    }
    descriptor
}

/// A failure that stops the run, with the file it was met in.
pub(crate) fn failed(input: &Input, failure: &Failure) -> String {
    failed_at(input.file.as_deref(), failure)
}

/// A failure that stops the run, with the file it was met in, where there is one.
pub(crate) fn failed_at(file: Option<&str>, failure: &Failure) -> String {
    match file {
        Some(file) => format!("{file}: {failure}"),
        None => failure.to_string(),
    }
}

/// A parameter nothing in the statement types is an error at its first use, unless the project
/// file says `allow_untyped_params: true`, as the type check says it (src/module-types.ts). A statement
/// the engine refused already was not analyzed to its end, and is not asked.
fn untyped_params(sql: &str, analysis: &Analysis, dialect: Dialect, project: &Project) -> Vec<Diagnostic> {
    // A MySQL session reads its strings by its sql_mode, which the lexer alone does not know: the
    // placeholders are the ones the analysis read.
    let placeholders: Vec<(String, usize, usize)> = match dialect {
        Dialect::Mysql => analysis.rewritten.spans.iter().zip(&analysis.rewritten.order).map(|(&(start, end, _, _), name)| (name.clone(), start, end)).collect(),
        Dialect::Postgres | Dialect::Sqlite | Dialect::Sqlserver | Dialect::Clickhouse => reylo_engine_core::lex::lex(sql, dialect).map(|l| l.placeholders.into_iter().map(|p| (p.name, p.start, p.end)).collect()).unwrap_or_default(),
    };
    let file = project.file.as_deref().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| ".reylo.yaml".into());
    analysis
        .params
        .iter()
        .filter(|p| matches!(p.ty.kind, Kind::Unknown))
        .map(|p| {
            let at = placeholders.iter().find(|(name, _, _)| *name == p.name);
            // A MySQL placeholder's span takes in the `::type` the engine rewrote, which is no part of its name.
            let span = at.map_or_else(|| format!(":{}", p.name), |&(_, start, end)| sql.get(start..end).unwrap_or_default().to_string());
            let written = span.split("::").next().unwrap_or_default().trim_end().to_string();
            let (start, end) = at.map_or((0, 1), |&(_, start, _)| (utf16_offset(sql, start), utf16_offset(sql, start + written.len())));
            Diagnostic { message: format!("Nothing in the statement gives the parameter {written} a type; cast it, as in {written}::text, or set allow_untyped_params: true in {file}."), start, end, code: None }
        })
        .collect()
}

/// The statements `paths` name, read from the working directory `cwd`, and the files a directory's
/// search left out because git ignores them, which a message saying none was found names.
pub(crate) fn files(paths: &[String], cwd: &Path) -> Result<(Vec<Input>, Vec<PathBuf>), String> {
    let mut inputs = Vec::new();
    let mut ignored = Vec::new();
    for path in paths {
        inputs.extend(read_inputs(path, cwd, &mut ignored)?);
    }
    Ok((inputs, ignored))
}

/// The statements a path names: a file's text, every `.sql` file under a directory, or standard
/// input; and into `ignored`, the files a directory's search left out because git ignores them.
fn read_inputs(path: &str, cwd: &Path, ignored: &mut Vec<PathBuf>) -> Result<Vec<Input>, String> {
    if path == "-" {
        let mut sql = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut sql).map_err(|e| format!("cannot read standard input: {e}"))?;
        return Ok(vec![Input { file: None, path: None, sql: unmarked(sql), database: 0 }]);
    }
    let found = reylo_build::files::sql_files(path, cwd)?;
    ignored.extend(found.ignored);
    found
        .files
        .into_iter()
        .map(|file| {
            let sql = unmarked(std::fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", shown(cwd, &file)))?);
            Ok(Input { file: Some(shown(cwd, &file)), path: Some(cwd.join(&file)), sql, database: 0 })
        })
        .collect()
}

/// A file's text without the byte order mark a file saved as UTF-8 with one opens with, which is no
/// part of the statement: `reylo sql --file` runs the statement alone, and a place is at the line
/// and column an editor shows. Every analysis reads the mark as blank space already
/// ([`reylo_engine_core::api`]).
pub(crate) fn unmarked(sql: String) -> String {
    match sql.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => sql,
    }
}

/// A path from the working directory, written with `/`, as the type check writes it.
fn shown(cwd: &Path, path: &Path) -> String {
    match path.strip_prefix(cwd) {
        Ok(rest) => rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

fn usage(message: &str) -> i32 {
    eprintln!("reylo analyze: {message}\n\n{USAGE}");
    2
}

fn fail(message: &str) -> i32 {
    eprintln!("reylo analyze: {message}");
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_session_leaves_before_the_next_opens_and_a_hit_keeps_it_recent() {
        let mut sessions = Sessions::default();
        let key = |i| SessionKey { url: format!("postgres://localhost/db?application_name={i}"), local: None };
        let held = std::rc::Rc::new(());
        let mut opened = Vec::new();
        for i in [1, 2, 3, 4, 1, 5, 1, 2] {
            sessions.get_or_open(&key(i), async {
                assert!(std::rc::Rc::strong_count(&held) <= 4);
                opened.push(i);
                held.clone()
            }).await;
        }
        assert_eq!(opened, [1, 2, 3, 4, 5, 2]);
    }
}
