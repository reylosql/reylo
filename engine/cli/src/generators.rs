//! Third-party code generators configured under `generators:` in `.reylo.yaml` or passed directly
//! after `--` (`reylo generate [<paths>...] -- <command> [<args>...]`), run over one-shot NDJSON
//! JSON-RPC 2.0 on stdio.
//!
//! Each generator receives the full `SchemaDescriptor` (with RTD `Type` on every column) and the
//! analyzed `QueryEntry[]` (with RTD `StatementDescriptor`, exact placeholder `text` parts, and
//! driver `bind` metadata on every query), writes its own files directly, and replies with one
//! JSON-RPC 2.0 response line.

use crate::analyze::{Database, Input, Session, Target as Statements};
use crate::problems;
use reylo_engine::project::{self, Project};
use reylo_engine_core::config::BUILTIN_GENERATORS;
use reylo_engine::schema::{self, SchemaDescriptor};
use reylo_engine::Failure;
use reylo_engine_core::api::Analysis;
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::types::{DialectVersion, Kind, StatementDescriptor};
use reylo_migrate::commands::paint;
use reylo_migrate::terminal::Stream;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn is_false(b: &bool) -> bool {
    !*b
}

/// The `params` object of a JSON-RPC 2.0 `generate` request.
#[derive(Debug, Clone, Serialize)]
pub struct GenerateParams<'a> {
    pub version: &'static str,
    pub dialect: &'a DialectVersion,
    pub root: String,
    #[serde(skip_serializing_if = "is_false")]
    pub scoped: bool,
    pub schema: &'a SchemaDescriptor,
    pub queries: &'a [QueryEntry],
}

/// One analyzed `.sql` query file passed to a generator.
#[derive(Debug, Clone, Serialize)]
pub struct QueryEntry {
    /// Path relative to the project root, with `/`.
    pub file: String,
    /// Raw `.sql` text as written on disk.
    pub raw: String,
    /// Full RTD `StatementDescriptor`.
    pub descriptor: StatementDescriptor,
    /// `descriptor.sql` cut at each bare driver token (never a cast or wrapper);
    /// `strings.len() == slots.len() + 1` with empty strings kept.
    pub text: QueryText,
    /// How a database driver binds parameter values for `descriptor.sql`.
    pub bind: QueryBind,
    /// Whether the run time writes the statement again for each call, as a MySQL `::row` or `::rows`
    /// insert that leaves out the columns a call leaves out: `text` and `bind` are then those of a
    /// call that gives every one.
    #[serde(skip_serializing_if = "is_false")]
    pub dynamic: bool,
    /// MySQL only: session quoting flags required for `text.slots` to match placeholders.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql_mode: Option<MysqlSqlMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct QueryText {
    pub strings: Vec<String>,
    pub slots: Vec<SqlSlot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SqlSlot {
    /// 0-based index into `descriptor.params`.
    pub index: usize,
    /// Bare driver placeholder token in `descriptor.sql` (`"$1"`, `"?"`, `"@p_1"`, `"{id:Int64}"`).
    pub token: String,
    /// Bind-by-name key when `bind.by == "name"` (`"p_1"` on SQL Server, `"id"` on ClickHouse).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// ClickHouse native parameter type inside `{name:Type}` (e.g. `"Int64"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum QueryBind {
    Position { order: Vec<usize> },
    Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MysqlSqlMode {
    pub backslash_escapes: bool,
    pub ansi_quotes: bool,
}

/// The optional `result` payload a generator may return in its JSON-RPC 2.0 response.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GenerateResult {
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// One generator invocation: either a named entry from `.reylo.yaml` (run from `project.root`) or
/// an ad-hoc `-- <command> [<args>...]` invocation (run from the caller's `cwd`).
struct Target<'a> {
    name: Option<&'a str>,
    command: &'a [String],
    work_dir: &'a Path,
}

/// Runs configured generators (all when `selected_names` is empty, or the `-g` subset) or an ad-hoc
/// command passed after `--`, with optional positional query paths/globs and `--url`.
pub fn run(selected_names: &[String], paths: &[String], url: Option<String>, adhoc_cmd: Option<&[String]>) -> i32 {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let env: HashMap<String, String> = std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
    let project = match Project::resolve(&cwd, env.clone()) {
        Ok(project) => project,
        Err(message) => {
            eprintln!("reylo generate: {message}");
            return 2;
        }
    };
    if let Some(notice) = project.notice() {
        eprintln!("reylo generate: {notice}");
    }

    let selected: Vec<Target<'_>> = if let Some(cmd) = adhoc_cmd {
        vec![Target { name: None, command: cmd, work_dir: &cwd }]
    } else if !selected_names.is_empty() {
        let mut out = Vec::with_capacity(selected_names.len());
        for name in selected_names {
            match project.config.generators.get(name.as_str()) {
                Some(cmd) => out.push(Target { name: Some(name.as_str()), command: cmd, work_dir: &project.root }),
                None if BUILTIN_GENERATORS.contains(&name.as_str()) => {
                    eprintln!("reylo generate: -g {name} is now its own command, reylo generate:{name}, or a script whose command is [reylo, generate:{name}, ...] (reylo generate:{name} --help)");
                    return 2;
                }
                None if name == "go" => {
                    eprintln!("reylo generate: {GO_MODULE}");
                    return 2;
                }
                None => {
                    if project.config.scripts.contains_key(name.as_str()) {
                        eprintln!("reylo generate: {name} is under `scripts:`, which reylo run runs: reylo run {name}");
                        return 2;
                    }
                    let names = available_generators(&project);
                    eprintln!("reylo generate: no generator {name}: use {names} (reylo generate --help)");
                    return 2;
                }
            }
        }
        out
    } else {
        // Catch the spellings before `-g` and `generate:<name>` (`reylo generate typescript ...`, `reylo generate zod ...`)
        // when the first positional does not exist on disk and names a built-in or configured generator.
        if let Some(first) = paths.first() {
            if !cwd.join(first).exists() {
                if project.config.generators.contains_key(first.as_str()) {
                    eprintln!("reylo generate: `reylo generate {first}` is now `reylo generate -g {first}` (paths are positional; reylo generate --help)");
                    return 2;
                }
                if BUILTIN_GENERATORS.contains(&first.as_str()) {
                    eprintln!("reylo generate: `reylo generate {first}` is now `reylo generate:{first}` (reylo generate:{first} --help)");
                    return 2;
                }
                if first == "go" {
                    eprintln!("reylo generate: {GO_MODULE}");
                    return 2;
                }
            }
        }
        if project.config.generators.is_empty() {
            let file = project
                .file
                .as_deref()
                .map(|p| shown(&cwd, p))
                .unwrap_or_else(|| ".reylo.yaml".to_string());
            eprintln!("reylo generate: no generators configured under `generators:` in {file}; run {}, or your own scripts with reylo run (reylo run --help)", builtins("or"));
            return 2;
        }
        project
            .config
            .generators
            .iter()
            .map(|(k, cmd)| Target { name: Some(k.as_str()), command: cmd, work_dir: &project.root })
            .collect()
    };

    // A generator whose command names a variable nothing sets runs nothing, and neither does any other;
    // nor does one whose command names a built-in that isn't one, or runs it through anything but `reylo`.
    for target in &selected {
        let label = target.name.map_or_else(|| "the command after --".to_string(), |name| format!("generator `{name}`"));
        let checked = match target.name {
            Some(name) => project.generator(name),
            None => Ok(()),
        };
        if let Err(message) = checked.and_then(|()| check_builtin(&label, target.command)) {
            eprintln!("reylo generate: {message}");
            return 2;
        }
    }

    // A built-in reads the paths its own arguments name, so paths given to a run of built-ins alone
    // would scope nothing; and the run's --url would replace one a built-in names itself.
    let label = |target: &Target<'_>| target.name.map_or_else(|| "the command after --".to_string(), |name| format!("generator `{name}`"));
    let only_builtins = selected.iter().all(|target| builtin(target.command).is_some());
    if !paths.is_empty() && only_builtins {
        eprintln!("reylo generate: paths scope the queries handed to configured generators, and the ones selected are built-ins, which read the paths in their own commands (reylo generate --help)");
        return 2;
    }
    if url.is_some() {
        if let Some(target) = selected.iter().find(|t| builtin(t.command).is_some() && t.command.iter().any(|arg| arg == "--url" || arg.starts_with("--url="))) {
            eprintln!("reylo generate: --url would replace the --url {} names in its own command; leave one of them out, or name the other generators with -g (reylo generate --help)", label(target));
            return 2;
        }
    }
    let builtin_url = match url.as_deref().filter(|_| !selected.iter().all(|t| builtin(t.command).is_none())).map(crate::named_url).transpose() {
        Ok(url) => url,
        Err(why) => {
            eprintln!("reylo generate: {why} (reylo generate --help)");
            return 2;
        }
    };
    match adhoc_cmd {
        Some(_) => now_run("To run the command:", "-- <command>", url.is_some()),
        None => now_run("To run a generator, move it to `scripts:` in .reylo.yaml, then:", "<name>", url.is_some()),
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    rt.block_on(run_all(&project, &cwd, &env, url, paths, &selected, builtin_url.as_deref()))
}

/// Says that `reylo generate` is `reylo run` now, and what to run in its place.
fn now_run(lead: &str, what: &str, at_url: bool) {
    let on = |style, text: &str| Stream::Stderr.paint(style, text);
    let command = format!("reylo run {}{what}", if at_url { "--url <url> " } else { "" });
    eprintln!("{} This command has a new name, and a later version removes this one", on("yellow", "!"));
    eprintln!("  {}\n    {}", on("dim", lead), on("cyan", &command));
    eprintln!("  {}\n    {}", on("dim", "What a generator reads changes with it:"), on("cyan", "https://reylo.dev/docs/codegen#reylo-generate"));
}

fn available_generators(project: &Project) -> String {
    if project.config.generators.is_empty() {
        "a name configured under `generators:` in .reylo.yaml".to_string()
    } else {
        project.config.generators.keys().map(String::as_str).collect::<Vec<_>>().join(", ")
    }
}

/// Where Go's generator runs, for a run of this binary that names it: Reylo for Go's own command
/// (`go/cmd/reylo`) writes Go itself, and this binary only analyzes for it.
pub(crate) const GO_MODULE: &str = "generate:go runs from Reylo's Go module: go tool reylo generate:go (after go get -tool github.com/reylosql/reylo/go/cmd/reylo)";

/// The variable that command names itself by, where it is what runs this binary.
pub(crate) const FROM_GO: &str = "REYLO_GO_MODULE";

/// Whether it is.
pub(crate) fn from_go() -> bool {
    std::env::var_os(FROM_GO).is_some()
}

/// Whether `name` is a generator this run has.
fn is_generator(name: &str) -> bool {
    BUILTIN_GENERATORS.contains(&name) || name == "go" && from_go()
}

/// The program that runs Reylo's command `sub`: this binary, or the command of Reylo's Go module, whose generator
/// is its own.
pub(crate) fn program(sub: Option<&str>) -> std::io::Result<PathBuf> {
    match std::env::var_os(FROM_GO) {
        Some(go) if sub == Some("generate:go") => Ok(go.into()),
        _ => std::env::current_exe(),
    }
}

/// The built-in generators' commands, as `reylo generate:typescript or reylo generate:rust-sqlx`. Blood's
/// has its own help, and is listed once its docs are.
pub(crate) fn builtins(conjunction: &str) -> String {
    let listed: Vec<_> = from_go().then_some(&"go").into_iter().chain(BUILTIN_GENERATORS.iter().filter(|name| **name != "blood")).collect();
    let (last, others) = listed.split_last().expect("a built-in generator");
    let commands: Vec<_> = others.iter().map(|name| format!("reylo generate:{name}")).collect();
    format!("{} {conjunction} reylo generate:{last}", commands.join(", "))
}

/// Refuses a generator whose command runs `reylo` with no built-in generator after it, or a built-in
/// other than as `[reylo, generate:<name>, ...]`, as through `npx`: its output would be read as a
/// JSON-RPC reply. `label` names it, as `generator \`queries\``.
fn check_builtin(label: &str, command: &[String]) -> Result<(), String> {
    let is_builtin = |arg: &str| arg.strip_prefix("generate:").is_some_and(is_generator);
    match command {
        [reylo, rest @ ..] if reylo == "reylo" => match rest.first() {
            Some(sub) if is_builtin(sub) => Ok(()),
            sub => Err(format!("{label} runs `reylo{}`, which is no generator: a generator that runs reylo runs {}", sub.map(|s| format!(" {s}")).unwrap_or_default(), builtins("or"))),
        },
        _ => {
            let is_reylo = |arg: &str| matches!(Path::new(arg).file_name().and_then(|n| n.to_str()), Some("reylo" | "reylo.exe"));
            match command.windows(2).find(|pair| is_reylo(&pair[0]) && is_builtin(&pair[1])) {
                Some([_, sub]) => Err(format!("{label} runs {sub} through {}: write its command as [reylo, {sub}, ...], which runs it with this reylo", command[0])),
                _ => Ok(()),
            }
        }
    }
}

/// The built-in generator a configured command runs, `typescript` for `[reylo, generate:typescript, ...]`.
fn builtin(command: &[String]) -> Option<&str> {
    match command {
        [reylo, sub, ..] if reylo == "reylo" => sub.strip_prefix("generate:"),
        _ => None,
    }
}

/// Runs a `generators:` entry whose command is a built-in generator, `reylo generate:<name> <args>...`,
/// with this reylo, from the entry's directory, the project's root: the run's
/// positional paths scope only the analysis handed to the other generators, since a built-in writes
/// one whole file from the files its own arguments name. `url` is the run's `--url`, written out in full.
fn run_builtin(target: &Target<'_>, url: Option<&str>, project_file: Option<&Path>) -> i32 {
    let exe = match program(target.command.get(1).map(String::as_str)) {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("{} {}: cannot find the reylo binary to run: {e}", Stream::Stderr.paint("bold red", "✗"), target.name.unwrap_or("generator"));
            return 1;
        }
    };
    let mut command = Command::new(exe);
    // The child is this reylo, the version the run resolved; a relative REYLO_CONFIG, read from the
    // working directory, is written out in full.
    command.args(&target.command[1..]).current_dir(target.work_dir).env(crate::matched::MATCHED, "1");
    if std::env::var("REYLO_CONFIG").is_ok_and(|config| !config.is_empty()) {
        if let Some(file) = project_file {
            command.env("REYLO_CONFIG", file);
        }
    }
    if let Some(url) = url {
        command.arg("--url").arg(url);
    }
    match command.status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(e) => {
            eprintln!("{} {}: cannot run {}: {e}", Stream::Stderr.paint("bold red", "✗"), target.name.unwrap_or("generator"), target.command[1]);
            1
        }
    }
}

/// Builds exact-token `QueryText` and driver `QueryBind` metadata from an analyzed statement.
pub(crate) fn build_query_text_and_bind(dialect: Dialect, analysis: &Analysis, descriptor: &StatementDescriptor) -> Result<(QueryText, QueryBind), String> {
    let sql = &descriptor.sql;
    let mut strings = Vec::with_capacity(analysis.rewritten.tokens.len() + 1);
    let mut slots = Vec::with_capacity(analysis.rewritten.tokens.len());
    let mut cursor = 0;

    for tok in &analysis.rewritten.tokens {
        if tok.start < cursor || tok.end < tok.start || tok.end > sql.len() || !sql.is_char_boundary(tok.start) || !sql.is_char_boundary(tok.end) {
            return Err(format!("internal error: placeholder span {}..{} is out of bounds for rewritten SQL", tok.start, tok.end));
        }
        strings.push(sql[cursor..tok.start].to_string());
        let token = &sql[tok.start..tok.end];
        let Some(index) = descriptor.params.iter().position(|p| p.name == tok.name) else {
            return Err(format!("internal error: placeholder token `{token}` references unknown parameter `{}`", tok.name));
        };
        let (key, native_type) = match dialect {
            Dialect::Sqlserver => (Some(token.strip_prefix('@').unwrap_or(token).to_string()), None),
            Dialect::Clickhouse => {
                let inner = token.strip_prefix('{').and_then(|s| s.strip_suffix('}')).unwrap_or(token);
                match inner.split_once(':') {
                    Some((k, ty)) => (Some(k.to_string()), Some(ty.to_string())),
                    None => (Some(tok.name.clone()), None),
                }
            }
            Dialect::Postgres | Dialect::Mysql | Dialect::Sqlite => (None, None),
        };
        slots.push(SqlSlot { index, token: token.to_string(), key, native_type });
        cursor = tok.end;
    }
    strings.push(sql[cursor..].to_string());

    let bind = match dialect {
        Dialect::Sqlserver | Dialect::Clickhouse => QueryBind::Name,
        Dialect::Postgres | Dialect::Mysql | Dialect::Sqlite => {
            let mut order = Vec::with_capacity(analysis.rewritten.order.len());
            for name in &analysis.rewritten.order {
                let Some(index) = descriptor.params.iter().position(|p| &p.name == name) else {
                    return Err(format!("internal error: bind order references unknown parameter `{name}`"));
                };
                order.push(index);
            }
            QueryBind::Position { order }
        }
    };

    Ok((QueryText { strings, slots }, bind))
}

async fn read_schema(session: &mut Session) -> Result<SchemaDescriptor, Failure> {
    match session {
        Session::Postgres(s) => schema::read_postgres(s).await,
        Session::Mysql(s) => schema::read_mysql(s).await,
        Session::Sqlite(s) => schema::read_sqlite(s),
        Session::Sqlserver(s) => schema::read_sqlserver(s).await,
        Session::Clickhouse(s) => schema::read_clickhouse(s),
    }
}

/// Runs the selected generators in order. The analysis the JSON-RPC generators share is made when the
/// first of them runs, from the database and files it names; if any of that fails, it is reported once
/// and every JSON-RPC generator is skipped, while each built-in, which reads its own, still runs.
async fn run_all(project: &Project, cwd: &Path, env: &HashMap<String, String>, url: Option<String>, paths: &[String], selected: &[Target<'_>], builtin_url: Option<&str>) -> i32 {
    // Each selected generator runs in order: a built-in as its own command, every other over one-shot
    // NDJSON JSON-RPC 2.0 on stdio, with the analysis made when the first of those runs.
    let child_env = project.resolved_env();
    // The highest of the generators' codes: 2, a database that can't be reached, says more than 1.
    let mut code = 0;
    let mut prepared: Option<Result<Prepared, i32>> = None;
    for target in selected {
        if builtin(target.command).is_some() {
            code = code.max(match run_builtin(target, builtin_url, project.file.as_deref()) {
                known @ (0 | 2) => known,
                _ => 1,
            });
            continue;
        }
        if prepared.is_none() {
            prepared = Some(prepare("reylo generate", project, cwd, env, url.clone(), paths).await);
        }
        let Some(Ok(analysis)) = &prepared else { continue };
        let params = analysis.params(project);
        let label = target.name.unwrap_or_else(|| {
            target
                .command
                .first()
                .and_then(|p| Path::new(p).file_name().and_then(|s| s.to_str()))
                .or_else(|| target.command.first().map(String::as_str))
                .unwrap_or("generator")
        });
        // A configured generator that runs `reylo generate` would run itself. Its command stays out of
        // the refusal, since an argument may hold a variable's value, such as a token.
        let env = target.name.map_or_else(|| Ok(child_env.clone()), |name| project.command_env(&format!("generators.{name}")).map_err(|why| format!("runs a command {why}")));
        match env.and_then(|env| invoke_generator(label, target.command, target.work_dir, &project.root, &env, &params)) {
            Ok(result) => {
                for warning in &result.warnings {
                    match target.name {
                        Some(name) => eprintln!("{} {name}: {warning}", Stream::Stderr.paint("yellow", "!")),
                        None => eprintln!("{} {warning}", Stream::Stderr.paint("yellow", "!")),
                    }
                }
                if result.files.is_empty() {
                    println!("{} {label}", paint("green", "✓"));
                } else {
                    for file in &result.files {
                        let p = Path::new(file);
                        let display = if p.is_absolute() { shown(cwd, p) } else { shown(cwd, &target.work_dir.join(p)) };
                        match target.name {
                            Some(name) => println!("{} {name}: wrote {display}", paint("green", "✓")),
                            None => println!("{} wrote {display}", paint("green", "✓")),
                        }
                    }
                }
            }
            Err(message) => {
                match target.name {
                    Some(name) => eprintln!("{} {name}: {message}", Stream::Stderr.paint("bold red", "✗")),
                    None => eprintln!("{} {message}", Stream::Stderr.paint("bold red", "✗")),
                }
                code = code.max(1);
            }
        }
    }
    match prepared {
        Some(Err(failed)) => code.max(failed),
        _ => code,
    }
}

/// What a run's commands are handed: the database, every query, and the schema.
pub(crate) struct Prepared {
    pub dialect: DialectVersion,
    pub queries: Vec<QueryEntry>,
    pub schema: SchemaDescriptor,
    pub scoped: bool,
}

impl Prepared {
    pub fn params(&self, project: &Project) -> GenerateParams<'_> {
        GenerateParams {
            version: env!("CARGO_PKG_VERSION"),
            dialect: &self.dialect,
            root: project.root.to_string_lossy().into_owned(),
            scoped: self.scoped,
            schema: &self.schema,
            queries: &self.queries,
        }
    }
}

/// The statements the analysis is made of, and their database: the `.sql` files the paths name, else
/// each a search of the project finds; or the exit code of the failure, which is already reported
/// under `command`, the command that ran.
fn locate(command: &str, project: &Project, cwd: &Path, env: &HashMap<String, String>, url: Option<String>, paths: &[String]) -> Result<Statements, i32> {
    let given = url.is_some();
    let failed = |message: String| {
        eprintln!("{command}: {message}");
        2
    };
    // The run's own project, read again as the database's.
    let own = Project::resolve(cwd, env.clone()).map_err(failed)?;
    let database = Database::of(own, url, cwd).map_err(failed)?;

    // Gather `.sql` files: either explicitly scoped via CLI args, or discovered under `project.root`
    // (a search, which leaves out the project's Reylo directory and build and dependency folders).
    let scoped = !paths.is_empty();
    let mut sql_paths = match discover_queries(project, cwd, paths) {
        Ok(list) => list,
        Err(errors) => {
            for line in errors {
                eprintln!("{} {line}", Stream::Stderr.paint("bold red", "✗"));
            }
            return Err(1);
        }
    };
    // A path named outright that belongs to another project is refused, unless --url names the
    // database; a search leaves the files of other projects below this one's root out.
    if scoped && !given {
        for path in &sql_paths {
            if let Some(other) = path.parent().and_then(|dir| other_project(project, dir, cwd, env)) {
                return Err(failed(format!("{} belongs to a different project ({}); run {command} from that package or pass --url", shown(cwd, path), shown(cwd, &other))));
            }
        }
    } else if !scoped {
        sql_paths.retain(|path| path.parent().is_none_or(|dir| other_project(project, dir, cwd, env).is_none()));
    }

    let mut inputs = Vec::with_capacity(sql_paths.len());
    let mut unread = false;
    for path in sql_paths {
        let file = shown(&project.root, &path);
        match std::fs::read_to_string(&path) {
            Ok(sql) => inputs.push(Input { file: Some(file), path: Some(path), sql, database: 0 }),
            Err(e) => {
                eprintln!("{} cannot read {file}: {e}", Stream::Stderr.paint("bold red", "✗"));
                unread = true;
            }
        }
    }
    if unread {
        return Err(1);
    }
    // Sort deterministically by normalized forward-slash `file` path across all platforms.
    inputs.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(Statements::of_one(database, inputs, cwd.to_path_buf()))
}

/// The analysis a run's commands share, every query and the schema; or the exit code of the failure,
/// which is already reported under `command`, the command that ran.
pub(crate) async fn prepare(command: &str, project: &Project, cwd: &Path, env: &HashMap<String, String>, url: Option<String>, paths: &[String]) -> Result<Prepared, i32> {
    let scoped = !paths.is_empty();
    let mut target = locate(command, project, cwd, env, url, paths)?;
    let failed = |message: String| {
        eprintln!("{command}: {message}");
        2
    };
    let database = &target.databases[0];
    let dialect = database.dialect;
    let cache = database.project.home().map_err(failed)?.join(".cache");
    let mut session = database.open().await.map_err(failed)?;
    let version = DialectVersion { name: dialect.name().to_string(), version: session.version().to_string() };

    // 1. Read every query, then the schema once for every command, all under one state of it: a
    // migration that lands between the two would hand a command queries and tables that disagree.
    // On MySQL and ClickHouse the fingerprint takes in every database the account sees, so that it
    // moves with another project's too: a reading that comes out as the one before it stands.
    let mut attempt = 0;
    let mut before: Option<(Vec<StatementDescriptor>, Option<SchemaDescriptor>)> = None;
    let (read, mut schema) = loop {
        let mut reading = crate::kept::read(&mut session, &mut target, &cache, &version).await.map_err(|(at, failure)| failed(match target.inputs.get(at) {
            Some(input) => crate::analyze::failed(input, &failure),
            None => failure.to_string(),
        }))?;
        // None of the commands starts if any query has an error, so none reads the schema.
        let mut schema = None;
        if reading.reads.iter().all(|(descriptor, _)| descriptor.diagnostics.is_empty()) {
            schema = Some(read_schema(&mut session).await.map_err(|failure| failed(format!("cannot read database schema: {failure}")))?);
        }
        if reading.stands(&mut session, dialect).await.map_err(|failure| failed(failure.to_string()))? {
            break (reading.reads, schema);
        }
        let now = (reading.reads.iter().map(|(descriptor, _)| descriptor.clone()).collect(), schema);
        if before.as_ref() == Some(&now) {
            break (reading.reads, now.1);
        }
        before = Some(now);
        attempt += 1;
        if attempt == crate::generate::ANALYSES {
            return Err(failed("The database's schema kept changing while Reylo read it: run this again once the change is done".into()));
        }
        session.forget();
    };
    let mut queries = Vec::with_capacity(read.len());
    let mut has_errors = false;
    let mut reported = problems::Report::new(Stream::Stderr);
    for (input, (descriptor, analysis)) in target.inputs.drain(..).zip(read) {
        let (rel, raw) = (input.file.unwrap_or_default(), input.sql);
        if !descriptor.diagnostics.is_empty() {
            reported.problems(Some(&rel), &raw, problems::errors(&raw, &descriptor.diagnostics));
            has_errors = true;
            continue;
        }
        let Some(analysis) = analysis else {
            continue;
        };
        let dynamic = has_dynamic_mysql_rows_insert(dialect, &analysis);
        // A generator that knows only `reylo generate`'s request would write it as one that isn't.
        if dynamic && command == "reylo generate" {
            reported.line(&format!("{} {rel}: MySQL ::row/::rows insert with optional columns rewrites its SQL per call and cannot be emitted as one static query for custom generators", Stream::Stderr.paint("bold red", "✗")));
            has_errors = true;
            continue;
        }
        let (text, bind) = match build_query_text_and_bind(dialect, &analysis, &descriptor) {
            Ok(pair) => pair,
            Err(message) => {
                reported.line(&format!("{} {rel}: {message}", Stream::Stderr.paint("bold red", "✗")));
                has_errors = true;
                continue;
            }
        };
        let sql_mode = analysis.sql_mode.map(|m| MysqlSqlMode { backslash_escapes: m.backslash_escapes, ansi_quotes: m.ansi_quotes });
        queries.push(QueryEntry { file: rel, raw, descriptor, text, bind, dynamic, sql_mode });
    }
    if has_errors {
        // A run of named scripts takes no paths.
        match command {
            "reylo run" => {}
            _ if scoped => {}
            _ => reported.line(&format!("hint: pass paths or a glob to scope queries, as `{command} 'src/queries/**/*.sql'`")),
        }
        return Err(1);
    }

    let schema = schema.take().expect("read where no query has an error");
    Ok(Prepared { dialect: version, queries, schema, scoped })
}

/// Whether a MySQL statement uses a `::row` or `::rows` insert parameter with at least one
/// optional/nullable member, which rewrites its column/value lists per call at runtime and has no
/// single static SQL text.
fn has_dynamic_mysql_rows_insert(dialect: Dialect, analysis: &Analysis) -> bool {
    if dialect != Dialect::Mysql {
        return false;
    }
    analysis.structured.iter().any(|s| {
        if s.lists.is_empty() {
            return false;
        }
        analysis.params.iter().any(|p| {
            if p.name != s.name {
                return false;
            }
            let fields = match &p.ty.kind {
                Kind::Struct(st) => &st.fields,
                Kind::Array(arr) => match &arr.element.ty.kind {
                    Kind::Struct(st) => &st.fields,
                    _ => return false,
                },
                _ => return false,
            };
            fields.iter().any(|f| f.optional)
        })
    })
}

/// Discovers `.sql` files to analyze: explicitly passed paths/globs when non-empty, else every
/// `.sql` file a search of `project.root` finds, which leaves out the project's Reylo directory.
/// The project file, else the root, of the project the `.sql` files in `dir` belong to, where that is
/// not `project`: a directory with a project file of its own, or a package that is its own project
/// through migrations alone.
fn other_project(project: &Project, dir: &Path, cwd: &Path, env: &HashMap<String, String>) -> Option<PathBuf> {
    let file = project::find(dir, cwd, env);
    if file.is_none() && project::project_dir(dir, env).is_none() {
        return None;
    }
    let root = crate::ts_packages::normalize_path(&cwd.join(project::project_root(dir, cwd, env)));
    (project.file != file || crate::ts_packages::normalize_path(&project.root) != root).then(|| file.unwrap_or(root))
}

fn discover_queries(project: &Project, cwd: &Path, paths: &[String]) -> Result<Vec<PathBuf>, Vec<String>> {
    if !paths.is_empty() {
        return reylo_build::files::gather(paths, cwd);
    }
    // The search leaves out the project's Reylo directory, which holds its schema and migrations.
    Ok(reylo_build::files::sql_files(".", &project.root).map_err(|e| vec![e])?.files)
}

/// Builds a `Command` for `(program, args)`. On Windows, resolves `.cmd`/`.bat` shims (such as
/// `npx`, `pnpm`, `yarn`, or `node_modules/.bin/*`) via `PATH` + `PATHEXT`.
pub(crate) fn build_command(program: &str, args: &[String], work_dir: &Path, project_root: &Path, env: &HashMap<String, String>) -> Command {
    #[cfg(windows)]
    {
        if let Some(resolved) = resolve_windows_program(program, work_dir, env) {
            // A batch file is run through cmd.exe by the standard library, which writes each argument so
            // that cmd.exe reads it whole, or refuses one it can't.
            let mut cmd = Command::new(resolved);
            cmd.args(args).current_dir(work_dir).envs(env).env("REYLO_PROJECT_ROOT", project_root).env_remove(FROM_GO);
            return cmd;
        }
    }
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(work_dir).envs(env).env("REYLO_PROJECT_ROOT", project_root).env_remove(FROM_GO);
    cmd
}

#[cfg(windows)]
fn resolve_windows_program(program: &str, root: &Path, env: &HashMap<String, String>) -> Option<PathBuf> {
    let p = Path::new(program);
    let pathext: Vec<String> = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATHEXT"))
        .map(|(_, v)| v.split(';').filter(|s| !s.is_empty()).map(String::from).collect())
        .unwrap_or_else(|| vec![".COM".into(), ".EXE".into(), ".BAT".into(), ".CMD".into()]);
    let has_ext = p.extension().is_some();
    let probe = |dir: &Path| -> Option<PathBuf> {
        let base = dir.join(program);
        if has_ext {
            return base.is_file().then_some(base);
        }
        for ext in &pathext {
            let candidate = PathBuf::from(format!("{}{}", base.display(), ext));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    };
    if program.contains('\\') || program.contains('/') {
        let base_dir = if p.is_absolute() { Path::new("") } else { root };
        return probe(base_dir);
    }
    let path_var = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| v.as_str()).unwrap_or_default();
    for dir in std::env::split_paths(path_var) {
        if let Some(found) = probe(&dir) {
            return Some(found);
        }
    }
    None
}

/// Spawns one generator command, writes a single NDJSON JSON-RPC 2.0 `generate` request line to
/// its stdin and closes stdin (one-shot), reads one JSON-RPC 2.0 response line from its stdout,
/// closes stdout and waits for exit 0.
pub(crate) fn invoke_generator(
    name: &str,
    command: &[String],
    work_dir: &Path,
    project_root: &Path,
    env: &HashMap<String, String>,
    params: &GenerateParams<'_>,
) -> Result<GenerateResult, String> {
    let (program, args) = command.split_first().ok_or_else(|| format!("generator `{name}` has an empty command"))?;
    let request = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "generate",
        "params": params,
    });
    let mut payload = serde_json::to_string(&request).map_err(|e| format!("failed to serialize generate request: {e}"))?;
    payload.push('\n');

    let mut child = build_command(program, args, work_dir, project_root, env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("cannot start `{program}`: {e}"))?;

    let mut stdin = child.stdin.take().ok_or_else(|| "cannot open generator stdin".to_string())?;
    let stdout = child.stdout.take().ok_or_else(|| "cannot open generator stdout".to_string())?;

    // Write the one-shot request and immediately close stdin on a background thread so:
    // 1. Payloads larger than the OS pipe buffer never deadlock if the child replies early.
    // 2. Generators that read stdin to EOF (e.g. `json.load(sys.stdin)`, `fs.readFileSync(0)`)
    //    receive EOF immediately after the single line and never hang waiting for stdin to close.
    let writer = std::thread::spawn(move || -> Result<(), std::io::Error> {
        stdin.write_all(payload.as_bytes())?;
        stdin.flush()?;
        drop(stdin);
        Ok(())
    });

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let read_res = loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break Ok(false),
            Ok(_) if line.trim().is_empty() => continue,
            Ok(_) => break Ok(true),
            Err(e) => break Err(e),
        }
    };
    // Close our read end of stdout before waiting so a misbehaving child writing >pipe-buffer
    // bytes after line 1 receives EPIPE instead of blocking forever in `child.wait()`.
    drop(reader);

    let _write_res = writer.join().map_err(|_| "generator stdin writer panicked".to_string())?;
    let status = child.wait().map_err(|e| format!("failed waiting for `{program}`: {e}"))?;

    let got_line = read_res.map_err(|e| format!("failed reading generator stdout: {e}"))?;
    if !got_line {
        return Err(if status.success() {
            "exited without writing a JSON-RPC response on stdout".to_string()
        } else {
            format!("exited with {}", describe_status(status))
        });
    }

    let trimmed = line.trim();
    let obj: Map<String, Value> = match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => map,
        Ok(_) => {
            let snippet: String = trimmed.chars().take(120).collect();
            return Err(format!("invalid JSON-RPC response on stdout (expected a JSON object); got `{snippet}` (generators must write logs to stderr, not stdout)"));
        }
        Err(e) => {
            let snippet: String = trimmed.chars().take(120).collect();
            return Err(format!("invalid JSON-RPC response on stdout ({e}); got `{snippet}` (generators must write logs to stderr, not stdout)"));
        }
    };

    match obj.get("jsonrpc").and_then(Value::as_str) {
        Some("2.0") => {}
        Some(version) => return Err(format!("unsupported JSON-RPC version `{version}` (expected `2.0`)")),
        None => return Err("JSON-RPC response is missing `jsonrpc: \"2.0\"`".to_string()),
    }
    if let Some(err_val) = obj.get("error").filter(|v| !v.is_null()) {
        let code = err_val.get("code").and_then(Value::as_i64);
        let message = err_val.get("message").and_then(Value::as_str).unwrap_or("unknown generator error").to_string();
        return Err(match code {
            Some(c) => format!("{message} (code {c})"),
            None => message,
        });
    }
    match obj.get("id") {
        Some(id) if id == &Value::from(1) => {}
        Some(id) => return Err(format!("unexpected JSON-RPC response id {id} (expected 1)")),
        None => return Err("JSON-RPC response is missing `id` (expected 1)".to_string()),
    }
    if !status.success() {
        return Err(format!("exited with {}", describe_status(status)));
    }
    // Check key presence directly so `"result": null` is distinguished from a missing `result` key.
    let result_val = obj.get("result").ok_or_else(|| "JSON-RPC response had neither `result` nor `error`".to_string())?;
    let parsed: GenerateResult = if result_val.is_null() {
        GenerateResult::default()
    } else {
        serde_json::from_value(result_val.clone()).map_err(|e| format!("invalid `result` in JSON-RPC response: {e}"))?
    };
    Ok(parsed)
}

fn describe_status(status: std::process::ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit code {code}"),
        None => "a signal".to_string(),
    }
}

fn shown(base: &Path, path: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(rest) => rest.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"),
        Err(_) => path.to_string_lossy().replace('\\', "/"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reylo_engine::schema::SchemaDescriptor;

    fn sample_schema() -> SchemaDescriptor {
        SchemaDescriptor {
            dialect: DialectVersion { name: "sqlite".into(), version: "3.53.0".into() },
            default_schema: Some("main".into()),
            schemas: Vec::new(),
            extensions: Vec::new(),
            charset: None,
            collation: None,
            tables: Vec::new(),
            types: Vec::new(),
            routines: Vec::new(),
        }
    }

    #[test]
    fn invokes_ndjson_jsonrpc_generator_and_parses_result() {
        let dir = std::env::temp_dir().join(format!("reylo-gen-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let schema = sample_schema();
        let dialect = schema.dialect.clone();
        let params = GenerateParams {
            version: env!("CARGO_PKG_VERSION"),
            dialect: &dialect,
            root: dir.to_string_lossy().into_owned(),
            scoped: false,
            schema: &schema,
            queries: &[],
        };
        #[cfg(unix)]
        {
            let cmd = vec![
                "sh".to_string(),
                "-c".to_string(),
                r#"read -r line; printf '{"jsonrpc":"2.0","id":1,"result":{"files":["out.txt"],"warnings":["heads up"]}}\n'"#.to_string(),
            ];
            let res = invoke_generator("demo", &cmd, &dir, &dir, &HashMap::new(), &params).unwrap();
            assert_eq!(res.files, vec!["out.txt"]);
            assert_eq!(res.warnings, vec!["heads up"]);

            // `"result": null` is valid JSON-RPC 2.0 for a void response, and reading stdin to EOF
            // (e.g. `cat >/dev/null`) must not deadlock.
            let eof_null_cmd = vec![
                "sh".to_string(),
                "-c".to_string(),
                r#"cat >/dev/null; printf '{"jsonrpc":"2.0","id":1,"result":null}\n'"#.to_string(),
            ];
            let res = invoke_generator("eof-null", &eof_null_cmd, &dir, &dir, &HashMap::new(), &params).unwrap();
            assert!(res.files.is_empty());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn surfaces_jsonrpc_errors_and_stdout_corruption() {
        let dir = std::env::temp_dir();
        let schema = sample_schema();
        let dialect = schema.dialect.clone();
        let params = GenerateParams {
            version: env!("CARGO_PKG_VERSION"),
            dialect: &dialect,
            root: dir.to_string_lossy().into_owned(),
            scoped: false,
            schema: &schema,
            queries: &[],
        };
        #[cfg(unix)]
        {
            let err_cmd = vec![
                "sh".to_string(),
                "-c".to_string(),
                r#"read -r line; printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"boom"}}\n'"#.to_string(),
            ];
            let err = invoke_generator("bad", &err_cmd, &dir, &dir, &HashMap::new(), &params).unwrap_err();
            assert!(err.contains("boom"), "{err}");

            let noisy_cmd = vec!["sh".to_string(), "-c".to_string(), r#"read -r line; echo "hello from console.log""#.to_string()];
            let err = invoke_generator("noisy", &noisy_cmd, &dir, &dir, &HashMap::new(), &params).unwrap_err();
            assert!(err.contains("stderr"), "{err}");

            // A child that prints >128 KB of non-JSON to stdout must not deadlock on child.wait().
            let flood_cmd = vec![
                "sh".to_string(),
                "-c".to_string(),
                r#"read -r line; i=0; while [ $i -lt 2000 ]; do echo "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"; i=$((i+1)); done"#.to_string(),
            ];
            let err = invoke_generator("flood", &flood_cmd, &dir, &dir, &HashMap::new(), &params).unwrap_err();
            assert!(err.contains("stderr"), "{err}");

            // Missing or non-string `jsonrpc` version must be rejected.
            let missing_ver_cmd = vec!["sh".to_string(), "-c".to_string(), r#"read -r line; printf '{"id":1,"result":{}}\n'"#.to_string()];
            let err = invoke_generator("missing-ver", &missing_ver_cmd, &dir, &dir, &HashMap::new(), &params).unwrap_err();
            assert!(err.contains("jsonrpc"), "{err}");
            let bad_ver_cmd = vec!["sh".to_string(), "-c".to_string(), r#"read -r line; printf '{"jsonrpc":2,"id":1,"result":{}}\n'"#.to_string()];
            let err = invoke_generator("bad-ver", &bad_ver_cmd, &dir, &dir, &HashMap::new(), &params).unwrap_err();
            assert!(err.contains("jsonrpc"), "{err}");
        }
    }

    #[test]
    fn builds_exact_token_text_and_bind_across_dialects() {
        use reylo_engine_core::lex::{self, Target};
        use reylo_engine_core::types::Type;

        let join = |t: &QueryText| -> String {
            assert_eq!(t.strings.len(), t.slots.len() + 1);
            let mut out = t.strings[0].clone();
            for (slot, after) in t.slots.iter().zip(&t.strings[1..]) {
                out.push_str(&slot.token);
                out.push_str(after);
            }
            out
        };

        // 1. Postgres out-of-order positional ($2 ... $1) with non-ASCII before placeholder.
        let pg_sql = "select 'café', $2, $1";
        let mut pg = reylo_engine_core::analysis::bare_of(pg_sql, Dialect::Postgres, Vec::new());
        pg.params = vec![
            reylo_engine_core::api::Param::new("1", Type::unknown()),
            reylo_engine_core::api::Param::new("2", Type::unknown()),
        ];
        let pg_desc = pg.descriptor(pg_sql, DialectVersion { name: "postgres".into(), version: "18".into() });
        let (text, bind) = build_query_text_and_bind(Dialect::Postgres, &pg, &pg_desc).unwrap();
        assert_eq!(join(&text), pg_desc.sql);
        assert_eq!(text.strings, ["select 'café', ", ", ", ""]);
        assert_eq!(text.slots, [
            SqlSlot { index: 1, token: "$2".into(), key: None, native_type: None },
            SqlSlot { index: 0, token: "$1".into(), key: None, native_type: None },
        ]);
        assert_eq!(bind, QueryBind::Position { order: vec![0, 1] });

        // 2. SQLite out-of-order ?2 ... ?1 rewrites to `?` bound in text order [1, 0].
        let sq_sql = "select ?2, ?1";
        let mut sq = reylo_engine_core::analysis::bare_of(sq_sql, Dialect::Sqlite, Vec::new());
        sq.params = vec![
            reylo_engine_core::api::Param::new("1", Type::unknown()),
            reylo_engine_core::api::Param::new("2", Type::unknown()),
        ];
        let sq_desc = sq.descriptor(sq_sql, DialectVersion { name: "sqlite".into(), version: "3.53".into() });
        let (text, bind) = build_query_text_and_bind(Dialect::Sqlite, &sq, &sq_desc).unwrap();
        assert_eq!(join(&text), sq_desc.sql);
        assert_eq!(text.slots, [
            SqlSlot { index: 1, token: "?".into(), key: None, native_type: None },
            SqlSlot { index: 0, token: "?".into(), key: None, native_type: None },
        ]);
        assert_eq!(bind, QueryBind::Position { order: vec![1, 0] });

        // 3. SQL Server named `@id` rewrites to `@p_1` with key `"p_1"`, even inside `CAST(...)`.
        let ms_sql = "select CAST(:id AS int)";
        let mut ms = reylo_engine_core::analysis::bare_of(ms_sql, Dialect::Sqlserver, Vec::new());
        ms.params = vec![reylo_engine_core::api::Param::new("id", Type::unknown())];
        // Widen `spans` as structured::analyze does around a cast, keeping `tokens` exact.
        ms.rewritten.spans[0] = (7, 23, 7, 24);
        let ms_desc = ms.descriptor(ms_sql, DialectVersion { name: "sqlserver".into(), version: "16".into() });
        let (text, bind) = build_query_text_and_bind(Dialect::Sqlserver, &ms, &ms_desc).unwrap();
        assert_eq!(join(&text), ms_desc.sql);
        assert_eq!(text.strings, ["select CAST(", " AS int)"]);
        assert_eq!(text.slots, [SqlSlot { index: 0, token: "@p_1".into(), key: Some("p_1".into()), native_type: None }]);
        assert_eq!(bind, QueryBind::Name);

        // 4. ClickHouse repeated `{id:Int64}` maps both occurrences to param index 0 with key + native_type.
        let ch_sql = "select {id:Int64} + {id:Int64}";
        let lexed = lex::lex(ch_sql, Dialect::Clickhouse).unwrap();
        let mut ch = reylo_engine_core::analysis::bare(ch_sql, &lexed, Dialect::Clickhouse, Vec::new());
        ch.rewritten = lex::rewrite_with(ch_sql, &lexed, Target::Braced, &|name, _| format!("{{{name}:Int64}}"));
        ch.params = vec![reylo_engine_core::api::Param::new("id", Type::unknown())];
        let ch_desc = ch.descriptor(ch_sql, DialectVersion { name: "clickhouse".into(), version: "25".into() });
        let (text, bind) = build_query_text_and_bind(Dialect::Clickhouse, &ch, &ch_desc).unwrap();
        assert_eq!(join(&text), ch_desc.sql);
        assert_eq!(text.strings, ["select ", " + ", ""]);
        assert_eq!(text.slots, [
            SqlSlot { index: 0, token: "{id:Int64}".into(), key: Some("id".into()), native_type: Some("Int64".into()) },
            SqlSlot { index: 0, token: "{id:Int64}".into(), key: Some("id".into()), native_type: Some("Int64".into()) },
        ]);
        assert_eq!(bind, QueryBind::Name);

        // 5. Parameterless query produces strings=[sql], slots=[].
        let plain_sql = "select 1";
        let plain = reylo_engine_core::analysis::bare_of(plain_sql, Dialect::Postgres, Vec::new());
        let plain_desc = plain.descriptor(plain_sql, DialectVersion { name: "postgres".into(), version: "18".into() });
        let (text, bind) = build_query_text_and_bind(Dialect::Postgres, &plain, &plain_desc).unwrap();
        assert_eq!(text.strings, ["select 1"]);
        assert!(text.slots.is_empty());
        assert_eq!(bind, QueryBind::Position { order: vec![] });

        // 6. Unmatched token or bind-order name fails closed instead of silently binding param 0.
        let mut bad = reylo_engine_core::analysis::bare_of("select $1", Dialect::Postgres, Vec::new());
        bad.params.clear();
        let bad_desc = bad.descriptor("select $1", DialectVersion { name: "postgres".into(), version: "18".into() });
        assert!(build_query_text_and_bind(Dialect::Postgres, &bad, &bad_desc).is_err());
        bad.rewritten.tokens.clear();
        bad.rewritten.order = vec!["ghost".into()];
        assert!(build_query_text_and_bind(Dialect::Postgres, &bad, &bad_desc).is_err());
    }
}
