//! `reylo`, one program for every database: the analysis engine a language's frontend talks to over
//! standard input and output (`reylo engine <database>`, one JSON request per line, one answer per
//! line), each statement's type descriptor on the command line (`reylo analyze`), and the
//! migrations (`reylo migrate`, `reylo db`, `reylo sql`), and each query's Rust module
//! (`reylo generate`). npm's `reylo` command runs it (src/cli.ts), but for
//! `reylo play`, the playground's server, which renders TypeScript and so runs in JavaScript.
//!
//! The binary is [`main`], which a project can also call from a binary of its own, to run the CLI at
//! the version its `Cargo.lock` holds, the same as its `reylo` crate's:
//!
//! ```toml
//! # tools/Cargo.toml
//! [dependencies]
//! reylo-cli = "…"
//! ```
//!
//! ```ignore
//! // tools/src/main.rs
//! fn main() {
//!     reylo_cli::main()
//! }
//! ```
//!
//! With `reylo = "run -q -p tools --"` under `[alias]` in `.cargo/config.toml`, `cargo reylo db push`
//! runs it.

mod agent;
mod analyze;
mod blood;
mod compact_json;
mod generate;
mod generators;
mod kept;
mod lint;
mod lsp;
mod matched;
mod problems;
mod run_output;
mod scans;
mod scripts;
mod ts_documents;
mod ts_module;
mod ts_packages;
mod ts_pieces;
mod typescript;
mod yaml;

use reylo_engine::project::{self, Project};
use reylo_migrate::terminal::Stream;
use reylo_migrate::Options;
use std::collections::HashMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The top-level help. `engine` is left out: a language's tooling runs it, not a person.
const USAGE: &str = "Usage: reylo <command> [flags]

Commands:
  analyze <paths>          Print the types Reylo infers for each statement
    --sql <statement>      Analyze this statement instead of files
    --url <url>            Use this database instead of the project's
    --format <format>      json (the default), yaml or typescript
    --format rust          Print each statement's Rust module for sqlx
  lint <paths>             Check statements for errors and missing indexes
    --watch                Check again on each save
    --url <url>            Use this database instead of the project's
  run <script>...          Run your own scripts, such as a code generator or
                           lint rules, with your schema and analyzed queries
    -- <command>           Run this command, without naming it in .reylo.yaml
    --url <url>            Use this database instead of the project's
  generate:typescript      Write queries into one TypeScript module
    --out <file>           The .ts file to write
    --url <url>            Use this database instead of the project's
  generate:rust-sqlx       Write queries into one Rust file for sqlx
    --out <file>           The .rs file to write
    --url <url>            Use this database instead of the project's
  generate:rust-tokio-postgres
                           Write queries into one Rust file for tokio-postgres
    --out <file>           The .rs file to write
    --url <url>            Use this database instead of the project's
  generate:rust-tiberius   Write queries into one Rust file for tiberius
    --out <file>           The .rs file to write
    --url <url>            Use this database instead of the project's
  generate:rust-clickhouse
                           Write queries into one Rust file for clickhouse
    --out <file>           The .rs file to write
    --url <url>            Use this database instead of the project's
  lsp                      Serve the language server for .sql files
    --dialect <name>       The dialect of files whose project names no database
    --allow-url-command    Run a $(command) in direct_url
  migrate <command>        Write, check and run migrations
  db <command>             Push, reset, wipe or print a development database
  sql <sql>                Run SQL as written, recording nothing
    --file <path>          Run a file's SQL too, after the text
    --url <url>            Use this database instead of the project's
    --format <format>      table, json or jsonl
  play                     Serve the playground on this machine
    --port <n>             The port, 4983 by default
    --no-open              Leave the browser closed
  agent <command>          Browse bundled docs and agent skills offline

Flags:
  -h, --help               Print this help
  --version                Print the version";

/// What the help of the command that Reylo's Go module runs lists too.
const GO_USAGE: &str = "  generate:go              Write Go code beside each .sql file (preview)
    --check                Fail where a file is missing or out of date
    --url <url>            Use this database instead of the project's";

pub(crate) const GENERATE_USAGE: &str = "Usage: reylo generate [<file.sql | directory | 'glob'> ...]
                      [-g <name>]... [--url <url>]
       reylo generate [<file.sql | directory | 'glob'> ...] [--url <url>]
                      -- <command> [<args>...]

Deprecated: reylo run replaces it, and a later version removes it.

Runs the generators configured under `generators:` in .reylo.yaml, each with
its own command and arguments, or an ad-hoc command after `--`.

  generators:
    queries: [reylo, generate:typescript, src/queries, --out, src/queries.ts]
    zod: [node, scripts/gen-zod.ts, --out, src/zod.ts]
  reylo generate 'queries/*.sql' -- node scripts/gen-zod.ts

With no -g flag, `reylo generate` runs every generator declared under
`generators:`. Pass -g <name> (repeatable) to run some of them, or
`-- <command> [<args>...]` to run one command directly with no .reylo.yaml
required (using DATABASE_URL or --url).

A command `reylo generate:<name> ...`, as `reylo generate:typescript ...`, runs
that built-in generator in its turn, with this reylo, from the project's
directory, reading the paths in its own arguments. Every other command receives
a one-shot NDJSON JSON-RPC 2.0 `generate` request on stdin carrying `schema` and
analyzed `queries` (with exact-token `text` parts and `bind` order), writes its
own files, and replies with one JSON-RPC response line on stdout. Positional
paths or globs scope the `queries` array to matching .sql files and set
`scoped: true`. Exits with 1 when any statement or generator fails, and with 2
when the database can't be reached.";

pub(crate) const RUST_SQLX_USAGE: &str = "Usage: reylo generate:rust-sqlx [<file.sql | directory | 'glob'> ...]
                      --out <file.rs> [--url <url>]

Writes every .sql file's module into one Rust file: Query, Row and .run() on
sqlx, as #[reylo::sql] expands them, typed by the project's database, or the
one --url names. Reads src/ when no paths are given. Exits with 1 when any
statement fails, and with 2 when the database can't be reached and reylo/.cache/
holds no analysis from before. Either writes nothing.";

pub(crate) const RUST_TOKIO_POSTGRES_USAGE: &str = "Usage: reylo generate:rust-tokio-postgres
                      [<file.sql | directory | 'glob'> ...]
                      --out <file.rs> [--url <url>]

Writes every .sql file's module into one Rust file: Query, Row and .run() on
tokio-postgres, as #[reylo::tokio_postgres::sql] expands them, typed by the
project's Postgres database, or the one --url names. Reads src/ when no paths
are given. Exits with 1 when any statement fails, and with 2 when the database
can't be reached and reylo/.cache/ holds no analysis from before. Either writes
nothing.";

pub(crate) const RUST_TIBERIUS_USAGE: &str = "Usage: reylo generate:rust-tiberius
                      [<file.sql | directory | 'glob'> ...]
                      --out <file.rs> [--url <url>]

Writes every .sql file's module into one Rust file: Query, Row and .run() on
tiberius, as #[reylo::sql] expands them, typed by the project's SQL
Server database, or the one --url names. Reads src/ when no paths are given.
Exits with 1 when any statement fails, and with 2 when the database can't be
reached and reylo/.cache/ holds no analysis from before. Either writes
nothing.";

pub(crate) const RUST_CLICKHOUSE_USAGE: &str = "Usage: reylo generate:rust-clickhouse
                      [<file.sql | directory | 'glob'> ...]
                      --out <file.rs> [--url <url>]

Writes every .sql file's module into one Rust file: Query, Row and .run() on
the clickhouse crate, as #[reylo::sql] expands them, typed by the
project's ClickHouse server, or the one --url names. Reads src/ when no paths
are given. Exits with 1 when any statement fails, and with 2 when the server
can't be reached and reylo/.cache/ holds no analysis from before. Either writes
nothing.";

const SQL_USAGE: &str = "Usage: reylo sql \"<sql>\"… [--file <path>]… [--format <format>]

Runs SQL as written, inline and from each --file (-f), in order, without
recording it in the migrations' history. It runs on the project's database;
--url names another.

Formats, for the rows a statement returns:
  table    The first 50 as a table, and how many more, the default
  json     Every row, in an array of objects for each result
  jsonl    Every row, as an object on a line of its own

Outside the table, each value is the database's own text, and null is null.
Only the rows go to standard output, and an error goes to standard error.

Exit codes:
  0  Every statement ran
  1  A statement was refused or failed, and those after it didn't run
  2  Can't reach the database, or can't read the command";

const MIGRATE_USAGE: &str = "Usage: reylo migrate <command> [flags]

Commands:
  init                     Start migrations from this database
    --schema <name>        A schema to read; repeat for more (Postgres; all by
                           default)
  new <name>               Write the next migration, from schema.sql or this
                           database
    --drop <names>         Allow dropping these tables, columns or partitions
    --rename <old>=<new>   Mark a table or column as renamed
    --blocking             Allow a statement that blocks writes while it reads
                           every row
    -a, --allow            Allow new schema lint findings for this change
    --no-strict-checks     Skip the pre-check before split Postgres check
                           constraints
  dev                      Apply pending migrations, rewinding if needed (may
                           drop data), and write the lock
  deploy                   Run what the lock lists, with no shadow database
    --dry-run              Try it on a shadow database, without running it here
      -- <command>         Then run the command, such as your build, typed
                           against that shadow
    --no-drift-check       Don't check the database for changes outside its
                           migrations, for one shared with another app
  status                   Check that this database and the files are in step
  lock                     Write the lock from this database's history
  release                  Free this database from an interrupted run (Aurora
                           DSQL, Turso Cloud)
  history push             Record the migrations this database's schema has
  history pull             Write the migrations this database ran into files

Flags:
  --url <url>              Use this database instead of direct_url
  --json                   Print the result as one JSON object
  -h, --help               Print this help

Exit codes:
  0  It worked, and nothing is out of step
  1  A migration is pending, was refused, or failed
  2  Can't reach the database, or can't read the command";

const DB_USAGE: &str = "Usage: reylo db <command> [flags]

Commands:
  push                     Sync this database with schema.sql (may drop data)
    --drop <names>         Allow dropping these tables, columns or partitions
    --rename <old>=<new>   Mark a table or column as renamed
    --force                Allow every drop
    -a, --allow            Allow new schema lint findings for this push
                           (or every save under --watch)
    --watch                Push again on each save
  reset                    Rebuild this database from the migrations
  wipe                     Delete every row, keeping the schema
  protect                  Refuse dev commands and unstated drops here
  unprotect                Allow dev commands and unstated drops again
  introspect               Print this database's schema as SQL
    --schema <name>        A schema to read; repeat for more (Postgres; all by
                           default)

Flags:
  --url <url>              Use this database instead of direct_url
  --json                   Print the result as one JSON object
  -h, --help               Print this help

Exit codes:
  0  It worked
  1  The command was refused or failed
  2  Can't reach the database, or can't read the command";

/// A group's help: `reylo migrate`'s or `reylo db`'s, or with none, `reylo`'s own.
fn usage(group: &str) -> &'static str {
    match group {
        "db" => DB_USAGE,
        "migrate" => MIGRATE_USAGE,
        _ => USAGE,
    }
}

/// Every command of those groups, as it's typed.
const COMMANDS: [&str; 15] = ["migrate init", "migrate new", "migrate dev", "migrate deploy", "migrate status", "migrate lock", "migrate release", "migrate history push", "migrate history pull", "db push", "db reset", "db wipe", "db protect", "db unprotect", "db introspect"];

/// Names another tool gives these commands, and the one each is here.
const ALSO_KNOWN_AS: [(&str, &str); 3] = [("create", "migrate new"), ("generate", "migrate new"), ("pull", "db introspect")];

/// A help as a terminal shows it: its headings bold, each command cyan, each flag yellow and what it
/// takes dim. Piped, it is the text alone.
fn painted_usage(group: &str) -> String {
    use reylo_migrate::commands::paint;
    // Run by Reylo's Go module, whose command it is.
    let go = if group == "reylo" && generators::from_go() { GO_USAGE } else { "" };
    let name = regex::Regex::new(r"^(\s+)(--?[a-z-]+(?:, --[a-z-]+)?(?: [a-z]+)?|[a-z][a-z: -]*?)( [<\[]\S+)?(\s{2}.*)$").unwrap();
    let lines = usage(group).lines().flat_map(|line| (line == "  lsp                      Serve the language server for .sql files").then_some(go).into_iter().flat_map(str::lines).chain([line])).map(|line| {
        if let Some(rest) = line.strip_prefix("Usage: ") {
            return format!("{} {rest}", paint("bold", "Usage:"));
        }
        if !line.starts_with(' ') && line.ends_with(':') {
            return paint("bold", line);
        }
        let Some(c) = name.captures(line) else { return line.to_string() };
        let style = if c[2].starts_with('-') { "yellow" } else { "cyan" };
        let takes = c.get(3).map_or(String::new(), |t| paint("dim", t.as_str()));
        format!("{}{}{takes}{}", &c[1], paint(style, &c[2]), &c[4])
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The arguments after a command: flags with values, lists, switches and the rest.
#[derive(Default)]
struct Args {
    values: HashMap<String, String>,
    schemas: Vec<String>,
    files: Vec<String>,
    drops: Vec<String>,
    renames: Vec<(String, String)>,
    switches: Vec<String>,
    rest: Vec<String>,
}

/// Every schema rule's name, for a message that lists them.
fn rule_names() -> String {
    reylo_migrate::schema_rule_names().collect::<Vec<_>>().join(", ")
}

/// The names a `--drop` value lists, split at each comma outside a quoted name, as a name with a
/// comma in it is written: `public."net.price,usd",tags`.
fn drop_names(value: &str) -> Vec<String> {
    let (mut out, mut name, mut quote) = (Vec::new(), String::new(), None::<char>);
    for ch in value.chars() {
        match (quote, ch) {
            (None, ',') => out.push(std::mem::take(&mut name)),
            (None, '"' | '`') => {
                quote = Some(ch);
                name.push(ch);
            }
            (Some(q), _) if ch == q => {
                quote = None;
                name.push(ch);
            }
            _ => name.push(ch),
        }
    }
    out.push(name);
    out.into_iter().map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect()
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = Args::default();
    let mut k = 0;
    while k < args.len() {
        let a = &args[k];
        // A flag's value may follow an `=`: --url=<url>, --rename=<old>=<new>.
        let (a, inline) = match a.split_once('=') {
            Some((flag, v)) if flag.starts_with("--") => (flag, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        let mut value = || -> Result<String, String> {
            if let Some(v) = &inline {
                return Ok(v.clone());
            }
            k += 1;
            args.get(k).filter(|v| !v.starts_with("--")).cloned().ok_or_else(|| format!("{a} needs a value"))
        };
        match a {
            "--url" | "--format" => {
                let v = value()?;
                out.values.insert(a[2..].to_string(), v);
            }
            "--schema" => out.schemas.push(value()?),
            "--file" | "-f" => out.files.push(value()?),
            "--drop" => out.drops.extend(drop_names(&value()?)),
            "-a" => out.switches.push("allow".to_string()),
            "--rename" => {
                let v = value()?;
                let (old, new) = v.split_once('=').ok_or_else(|| format!("--rename takes <old name>=<new name>, a table as users=accounts or a column as users.bio=about, not {v}"))?;
                out.renames.push((old.trim().to_string(), new.trim().to_string()));
            }
            s if s.starts_with("--") => out.switches.push(args[k][2..].to_string()),
            _ => out.rest.push(args[k].clone()),
        }
        k += 1;
    }
    Ok(out)
}

/// The project's settings for these commands, `--url` over the file; each needs a database.
/// `schema` is how the command reads the project's schema ([`SchemaRead`]).
fn settings(args: &Args, schema: SchemaRead, check_rules: bool) -> Result<(Options, Arc<Project>), String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let project = Arc::new(Project::resolve(&cwd, environment())?);
    let url = match args.values.get("url") {
        Some(url) => url.clone(),
        None => project.type_check_url()?.map(|(url, _)| url).unwrap_or_default(),
    };
    if url.is_empty() {
        return Err(project.missing_url());
    }
    let dialect = reylo_migrate::Dialect::of_url(&url).map_err(|e| e.message)?;
    let exclude = project.exclude()?;
    reylo_migrate::exclude::check(exclude, dialect)?;
    let shadow_url = project.shadow_url()?.map(str::to_string);
    if check_rules {
        check_allow(&project)?;
    }
    // The project's own files, in the directory `dir` names (`reylo`).
    let home = project.home()?;
    let schema_sql = home.join("schema.sql");
    Ok((Options {
        url,
        shadow_url,
        dir: home.join("migrations"),
        declared: declared(&project, &cwd, &schema_sql, schema)?,
        schema: schema_sql,
        lock: home.join(reylo_migrate::lock::LOCK),
        cache: home.join(".cache"),
        root: project.root.clone(),
        embedded: None,
        exclude: exclude.clone(),
        strict_checks: project.config.migrate.strict_checks.unwrap_or(true),
        drift_check: true,
    }, project))
}

fn check_allow(project: &Project) -> Result<(), String> {
    project.need("migrate.allow")?;
    if let Some(name) = project.migrate_allow.iter().flatten().find(|n| !reylo_migrate::schema_rule_names().any(|r| r == n.as_str())) {
        return Err(format!("migrate.allow names no rule {name}: the rules are {}", rule_names()));
    }
    Ok(())
}

/// The configuration can appear after the watch starts, or name a different set of env files.
fn watch_files(root: &Path, file: Option<&Path>, env_files: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = env_files.to_vec();
    if std::env::var_os("REYLO_CONFIG").is_some_and(|s| !s.is_empty()) {
        files.extend(file.map(Path::to_path_buf));
    } else {
        files.extend([".reylo.yaml", ".reylo.yml"].map(|name| root.join(name)));
    }
    files
}

/// A package that starts owning a project during the watch can't supply settings to its
/// parent's database. Nor may the parent take over if the original project's markers go away.
fn watched_project(root: &Path, cwd: &Path, files: Option<&mut Vec<PathBuf>>) -> Result<Project, String> {
    let project = Project::read_watching(root, cwd, environment(), |found, file, env| {
        if let Some(files) = files.filter(|_| found == root) {
            *files = watch_files(root, file, env);
        }
    }).map_err(|e| e.message)?;
    if project.root != root {
        return Err("settings would now come from another project. Refusing to apply them to the original database; restart the command to reselect the project.".into());
    }
    Ok(project)
}

// The rules and the declaration as written, with the environment its commands will see.
type WatchInputs = (Option<Vec<String>>, Option<(String, HashMap<String, String>)>);

/// A watch keeps its original database and paths. Read just the schema and its rules together,
/// validating the rules before even running a schema command.
fn watched_schema(opts: &Options, files: &mut Vec<PathBuf>) -> Result<(Option<Arc<reylo_migrate::Declared>>, WatchInputs), String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let project = Arc::new(watched_project(&opts.root, &cwd, Some(files))?);
    check_allow(&project)?;
    // A watch of schema.sql doesn't start running shell commands if the settings file changes.
    let mode = if opts.declared.is_some() { SchemaRead::Always } else { SchemaRead::Never };
    let schema = declared(&project, &cwd, &opts.schema, mode)?;
    if opts.declared.is_some() && schema.is_none() {
        return Err("The project file no longer sets migrate.schema".to_string());
    }
    let inputs = project.config.migrate.schema.as_ref().map(|sql| (sql.clone(), project.resolved_env()));
    Ok((schema, (project.migrate_allow.clone(), inputs)))
}

/// How a command reads the project's schema.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SchemaRead {
    /// It holds the migrations to the schema, so it reads it, running its commands.
    Always,
    /// A deploy: it holds the schema to the lock where reading it runs no command, and never runs one.
    WithoutCommands,
    /// It doesn't read the schema at all.
    Never,
}

/// The schema the project file's `migrate.schema` declares, refused beside a `schema.sql` it doesn't
/// name, whose tables no migration would make. Read it lazily from the same snapshot as its rules, once
/// per command (once per push under `--watch`). Only the probe for what to watch looks ahead.
fn declared(project: &Arc<Project>, cwd: &Path, schema_sql: &Path, mode: SchemaRead) -> Result<Option<Arc<reylo_migrate::Declared>>, String> {
    if project.config.migrate.schema.is_none() {
        return Ok(None);
    }
    let shown = |cwd: &Path, p: &Path| p.strip_prefix(cwd).unwrap_or(p).to_string_lossy().replace('\\', "/");
    if let Some(error) = project.unread_schema(schema_sql, |p| shown(cwd, p)) {
        return Err(error);
    }
    let file = project.file.clone().unwrap_or_else(|| project.root.join(".reylo.yaml"));
    let runs = project.migrate_schema_runs();
    if mode == SchemaRead::Never || (mode == SchemaRead::WithoutCommands && runs) {
        return Ok(Some(Arc::new(reylo_migrate::Declared::unread(file, runs))));
    }
    let (cwd, root, project, schema_sql) = (cwd.to_path_buf(), project.root.clone(), project.clone(), schema_sql.to_path_buf());
    let from = cwd.clone();
    let declared = reylo_migrate::Declared::new(file, runs, move || {
        // A schema.sql that appeared since the command started is refused as at its start.
        if let Some(error) = project.unread_schema(&schema_sql, |p| shown(&from, p)) {
            return Err(error);
        }
        project.migrate_schema()?.ok_or_else(|| "The project file no longer sets migrate.schema".to_string())
    })
    .probed(move || watched_project(&root, &cwd, None).is_ok_and(|p| p.migrate_schema_runs()));
    Ok(Some(Arc::new(declared)))
}

/// The process environment, a variable that isn't UTF-8 read lossily, as `reylo analyze` reads it.
fn environment() -> std::collections::HashMap<String, String> {
    std::env::vars_os().map(|(name, value)| (name.to_string_lossy().into_owned(), value.to_string_lossy().into_owned())).collect()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime")
}

/// A command's line on stdout, clear of the spinner's.
fn print(line: &str) {
    reylo_migrate::terminal::println(line);
}

fn eprint(line: &str) {
    reylo_migrate::terminal::eprintln(line);
}

/// A command that isn't one, said on stderr with exit 2; with `--json`, as the one JSON object every
/// command prints, `extra` (the usage) left out.
fn usage_error(group: &str, args: &[String], message: &str, extra: &str) -> i32 {
    if args.iter().take_while(|a| *a != "--").any(|a| a == "--json") {
        let named: Vec<&str> = args.iter().take_while(|a| !a.starts_with('-')).map(String::as_str).collect();
        let out = serde_json::json!({ "command": format!("reylo {group} {}", named.join(" ")).trim_end(), "ok": false, "exit": 2, "error": message, "log": [] });
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        eprintln!("{message}{extra}");
    }
    2
}

/// Why a command of `reylo migrate`, `reylo db` or `reylo sql` stopped, and what it exits with: 2
/// where the database gave no answer ([`reylo_migrate::Error::exit`]), and 1 for anything else.
struct Stopped {
    message: String,
    exit: i32,
}

impl From<String> for Stopped {
    fn from(message: String) -> Stopped {
        Stopped { message, exit: 1 }
    }
}

impl From<reylo_migrate::Error> for Stopped {
    fn from(e: reylo_migrate::Error) -> Stopped {
        Stopped { exit: e.exit(), message: e.message }
    }
}

/// The commands of `reylo migrate` and `reylo db`; with `--json`, a command refused before it starts
/// is one JSON object too.
fn group_command(group: &str, args: &[String]) -> Result<i32, Stopped> {
    let result = group_command_checked(group, args);
    match result {
        Err(e) if args.iter().take_while(|a| *a != "--").any(|a| a == "--json") => {
            let named: Vec<&str> = args.iter().take_while(|a| !a.starts_with('-')).map(String::as_str).collect();
            let out = serde_json::json!({ "command": format!("reylo {group} {}", named.join(" ")).trim_end(), "ok": false, "exit": e.exit, "error": e.message, "log": [] });
            println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
            Ok(e.exit)
        }
        other => other,
    }
}

fn group_command_checked(group: &str, args: &[String]) -> Result<i32, Stopped> {
    if args.is_empty() || args[0] == "help" || args.iter().take_while(|a| *a != "--").any(|a| matches!(a.as_str(), "--help" | "-h")) {
        println!("{}", painted_usage(group));
        return Ok(0);
    }
    // The words that name the command: `migrate history` takes one more.
    let words = if group == "migrate" && args[0] == "history" { args.len().min(2) } else { 1 };
    let command = format!("{group} {}", args[..words].join(" "));
    if group == "migrate" && args[0] == "history" && !COMMANDS.contains(&command.as_str()) {
        let message = match args.get(1).filter(|a| !a.starts_with('-')) {
            Some(word) => format!("reylo migrate history has no {word}: it takes push or pull"),
            None => "reylo migrate history takes push or pull".to_string(),
        };
        return Ok(usage_error(group, args, &message, ""));
    }
    if !COMMANDS.contains(&command.as_str()) {
        // A command of another group, whose names are near each other's, is named.
        let word = args[words - 1].as_str();
        let mut theirs: Vec<String> = COMMANDS.iter().filter(|c| c.rsplit(' ').next() == Some(word) && **c != command).map(|c| format!("reylo {c}")).collect();
        if theirs.is_empty() {
            theirs = ALSO_KNOWN_AS.iter().filter(|(name, _)| *name == word).map(|(_, c)| format!("reylo {c}")).collect();
        }
        if !theirs.is_empty() {
            return Ok(usage_error(group, args, &format!("reylo {group} has no {word}: it's {}", theirs.join(", or ")), ""));
        }
        return Ok(usage_error(group, args, &format!("reylo {group} has no command {word} (reylo {group} --help lists them)"), ""));
    }
    let command = command.as_str();
    // What follows `--` is a command to run, not flags: `deploy --dry-run -- next build`.
    let (flags, then) = match args[words..].iter().position(|a| a == "--") {
        Some(k) => (&args[words..words + k], Some(&args[words + k + 1..])),
        None => (&args[words..], None),
    };
    let parsed = parse(flags)?;
    let has = |s: &str| parsed.switches.iter().any(|x| x == s);
    // What a command doesn't take is refused, never passed over: deploy --dev must not run deploy, and
    // db reset --force must not seem to have overridden anything.
    let takes: &[&str] = match command {
        "db push" => &["watch", "force", "allow"],
        "migrate deploy" => &["dry-run", "no-drift-check"],
        "migrate new" => &["blocking", "allow", "strict-checks", "no-strict-checks"],
        _ => &[],
    };
    let short = args[..words].join(" ");
    let refused = |flag: &str| Ok(usage_error(group, args, &format!("reylo {group} {short} doesn't take {flag} (reylo {group} --help)"), ""));
    if parsed.values.contains_key("format") {
        return refused("--format");
    }
    // Every command takes --json, but for one that runs until it's stopped.
    if let Some(flag) = parsed.switches.iter().find(|s| *s != "json" && !takes.contains(&s.as_str())) {
        return refused(&format!("--{flag}"));
    }
    let json = has("json");
    if let Some(then) = then {
        if command != "migrate deploy" || !has("dry-run") {
            return Ok(usage_error(group, args, &format!("reylo {group} {short} runs no command after --: reylo migrate deploy --dry-run -- <command> does"), ""));
        }
        if then.is_empty() {
            return Ok(usage_error(group, args, "-- needs the command to run on the shadow database, as reylo migrate deploy --dry-run -- next build", ""));
        }
        if json {
            return Ok(usage_error(group, args, "reylo migrate deploy --dry-run -- <command> prints the command's output, so it can't print one JSON object", ""));
        }
    }
    if json && has("watch") {
        return Ok(usage_error(group, args, "reylo db push --watch runs until it's stopped, so it can't print one JSON object", ""));
    }
    if has("strict-checks") && has("no-strict-checks") {
        return Ok(usage_error(group, args, "reylo migrate new takes --strict-checks or --no-strict-checks, not both", ""));
    }
    if !matches!(command, "migrate new" | "db push") && !parsed.drops.is_empty() {
        return refused("--drop");
    }
    if !matches!(command, "migrate new" | "db push") && !parsed.renames.is_empty() {
        return refused("--rename");
    }
    if !matches!(command, "migrate init" | "db introspect") && !parsed.schemas.is_empty() {
        return refused("--schema");
    }
    if !parsed.files.is_empty() {
        return refused("--file");
    }
    if let Some(word) = parsed.rest.get(if command == "migrate new" { 1 } else { 0 }) {
        return refused(word);
    }
    if !json {
        let mut sql = None;
        // Introspect's stdout is its SQL alone, for a redirect: what it says goes to stderr.
        let code = if command == "db introspect" {
            reylo_migrate::commands::lines_on_stderr();
            run_group(command, &parsed, then, &mut eprint, &mut sql)
        } else {
            run_group(command, &parsed, then, &mut print, &mut sql)
        };
        // The schema alone on stdout, so that it can be saved with a redirect.
        if let Some(sql) = sql {
            print!("{sql}");
        }
        return code;
    }
    // With --json, one JSON object on stdout: whether it succeeded, each refusal with its code, what
    // the command found (status's rows), and every line it would have printed, plain.
    reylo_migrate::commands::set_color(false);
    reylo_migrate::terminal::set_spinner(false);
    reylo_migrate::commands::set_json(true);
    let mut lines: Vec<String> = Vec::new();
    let mut sql = None;
    let outcome = run_group(command, &parsed, None, &mut |l: &str| lines.push(l.to_string()), &mut sql);
    let named = if command == "migrate deploy" && has("dry-run") { "migrate deploy --dry-run".to_string() } else { command.to_string() };
    let mut out = serde_json::json!({ "command": format!("reylo {named}") });
    let (code, error) = match outcome {
        Ok(code) => (code, None),
        Err(e) => (e.exit, Some(e.message)),
    };
    out["ok"] = (code == 0).into();
    out["exit"] = code.into();
    if let Some(e) = error {
        out["error"] = e.into();
    }
    let problems = reylo_migrate::commands::reported();
    if !problems.is_empty() {
        out["problems"] = problems.into();
    }
    if let Some(result) = reylo_migrate::commands::result() {
        out["result"] = result;
    }
    if let Some(sql) = sql {
        out["sql"] = sql.into();
    }
    out["log"] = lines.into();
    println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    Ok(code)
}

/// Runs one command of `reylo migrate` or `reylo db`, its flags checked, and `then`, the command after
/// `--` that `deploy --dry-run` runs on its shadow; `db introspect`'s SQL goes to `sql`, for the caller
/// to print.
fn run_group(command: &str, parsed: &Args, then: Option<&[String]>, log: reylo_migrate::commands::Log<'_>, sql: &mut Option<String>) -> Result<i32, Stopped> {
    let has = |s: &str| parsed.switches.iter().any(|x| x == s);
    // The commands that hold the migrations to the schema read it; a deploy runs none of
    // `migrate.schema`'s commands where it runs, and the rest don't read it.
    let schema = match command {
        "migrate new" | "migrate dev" | "migrate status" | "migrate lock" | "migrate history push" | "db push" => SchemaRead::Always,
        "migrate deploy" if has("dry-run") => SchemaRead::Always,
        "migrate deploy" => SchemaRead::WithoutCommands,
        _ => SchemaRead::Never,
    };
    let check_rules = matches!(command, "migrate new" | "db push") || (command == "migrate deploy" && has("dry-run"));
    let (opts, project) = settings(parsed, schema, check_rules)?;
    let opts = Options { drift_check: !has("no-drift-check"), ..opts };
    // A run holds a session, which a transaction pooler shares out; `reylo sql` holds none.
    for (url, key) in std::iter::once((&opts.url, "direct_url")).chain(opts.shadow_url.as_ref().map(|u| (u, "shadow_url"))) {
        if let Some(refusal) = reylo_migrate::db::transaction_pooler(url, key) {
            return Err(refusal.into());
        }
    }
    // The home directory is no project's (project.rs), so nothing makes one there.
    if matches!(command, "migrate init" | "migrate history pull") && project::is_home(&opts.root, &environment()) {
        return Err(format!("{} won't write into your home directory: run it in your project's directory", command.trim_start_matches("migrate ")).into());
    }
    // These start from the database; the rest need a project to work on.
    if !matches!(command, "migrate init" | "migrate history pull" | "migrate release" | "db introspect" | "db wipe" | "db protect" | "db unprotect") && !opts.schema.exists() && !opts.dir.exists() {
        let home = opts.schema.parent().unwrap_or(&opts.root);
        return Err(format!("no {}/ directory here: start one with reylo migrate init, or set dir in .reylo.yaml", home.strip_prefix(&opts.root).unwrap_or(home).display()).into());
    }
    // A declared schema is read before any database is opened, and a schema that can't be read is
    // the command's refusal.
    // `--watch` reads it afresh for each run.
    if let (Some(declared), false) = (&opts.declared, has("watch")) {
        declared.read()?;
    }
    // The development commands change a database in ways no deploy wants.
    let in_ci = ci(std::env::var_os("CI").as_deref());
    let mut log = log;
    let rt = runtime();
    let run = in_scope(&parsed, &opts, matches!(command, "migrate dev" | "migrate new" | "db push" | "db reset" | "db wipe"), async {
        match command {
            "migrate init" => reylo_migrate::init(&opts, &parsed.schemas, &mut log).await,
            "migrate new" => {
                let strict_checks = if has("no-strict-checks") {
                    Some(false)
                } else if has("strict-checks") {
                    Some(true)
                } else {
                    None
                };
                let choices = reylo_migrate::Choices { drop: parsed.drops.clone(), rename: parsed.renames.clone(), blocking: has("blocking"), strict_checks };
                reylo_migrate::create(&opts, parsed.rest.first().map(String::as_str).unwrap_or_default(), &choices, &mut log).await
            }
            "migrate history push" => reylo_migrate::history_push(&opts, &mut log).await,
            "migrate history pull" => reylo_migrate::history_pull(&opts, &mut log).await,
            "migrate status" => reylo_migrate::status(&opts, &mut log).await,
            "migrate lock" => reylo_migrate::lock_from_history(&opts, &mut log).await,
            "migrate release" => reylo_migrate::release_database(&opts, &mut log).await,
            "migrate dev" => reylo_migrate::dev(&opts, in_ci, &mut log).await,
            "migrate deploy" if has("dry-run") => reylo_migrate::dry_run_then(&opts, then, &mut log).await,
            "migrate deploy" => reylo_migrate::deploy(&opts, &mut log).await,
            "db push" => {
                let push = reylo_migrate::Push { choices: reylo_migrate::Choices { drop: parsed.drops.clone(), rename: parsed.renames.clone(), ..Default::default() }, force: has("force") };
                if has("watch") {
                    reylo_migrate::db_push_watch(&opts, in_ci, &push, None, &mut log).await
                } else {
                    reylo_migrate::db_push(&opts, in_ci, &push, &mut log).await
                }
            }
            // Coloured only where stdout is a terminal, so never with --json.
            "db introspect" => reylo_migrate::db_introspect(&opts, &parsed.schemas, &mut log).await.map(|text| match text {
                Ok(text) => {
                    *sql = Some(reylo_migrate::terminal::highlight(&text, reylo_migrate::Dialect::of_url(&opts.url).unwrap_or(reylo_migrate::Dialect::Postgres)));
                    0
                }
                Err(code) => code,
            }),
            "db reset" => reylo_migrate::db_reset(&opts, in_ci, &mut log).await,
            "db wipe" => reylo_migrate::db_wipe(&opts, in_ci, &mut log).await,
            "db protect" => reylo_migrate::db_protect(&opts, &mut log).await,
            "db unprotect" => reylo_migrate::db_unprotect(&opts, &mut log).await,
            other => Err(reylo_migrate::Error::new(format!("unknown command {other}"))),
        }
    });
    let result = if check_rules {
        let watch = has("watch").then(|| (watch_files(&project.root, project.file.as_deref(), project.env_files()), watched_schema as fn(&Options, &mut _) -> _));
        rt.block_on(reylo_migrate::with_schema_rules(project.migrate_allow.clone(), has("allow"), watch, run))
    } else {
        rt.block_on(run)
    };
    Ok(result?)
}

/// Whether `CI` says this is CI: set, to anything but empty, `false` or `0`, which say it isn't.
fn ci(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| !(v.is_empty() || v.eq_ignore_ascii_case("false") || v == "0"))
}

/// `reylo generate [paths...] [-g <name>]... [--url <url>] [-- <command> ...]`.
fn generate_command(args: &[String]) -> i32 {
    let (before_dash, adhoc_cmd) = match args.iter().position(|a| a == "--") {
        Some(pos) => (&args[..pos], Some(&args[pos + 1..])),
        None => (args, None),
    };
    if before_dash.iter().any(|a| a == "--help" || a == "-h") {
        println!("{GENERATE_USAGE}");
        return 0;
    }

    let mut selected: Vec<String> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    let mut url: Option<String> = None;
    let mut rest = before_dash.iter();
    while let Some(arg) = rest.next() {
        if arg == "-g" || arg == "--generator" {
            match rest.next() {
                Some(name) if !name.is_empty() && !name.starts_with('-') => selected.push(name.clone()),
                _ => {
                    eprintln!("reylo generate: {arg} takes a generator name (reylo generate --help)");
                    return 2;
                }
            }
        } else if let Some(name) = arg.strip_prefix("--generator=").or_else(|| arg.strip_prefix("-g=")) {
            if name.is_empty() || name.starts_with('-') {
                eprintln!("reylo generate: --generator takes a generator name (reylo generate --help)");
                return 2;
            }
            selected.push(name.to_string());
        } else if arg == "--url" {
            match rest.next() {
                Some(u) if !u.is_empty() && !u.starts_with('-') => url = Some(u.clone()),
                _ => {
                    eprintln!("reylo generate: --url takes a database URL (reylo generate --help)");
                    return 2;
                }
            }
        } else if let Some(u) = arg.strip_prefix("--url=") {
            if u.is_empty() || u.starts_with('-') {
                eprintln!("reylo generate: --url takes a database URL (reylo generate --help)");
                return 2;
            }
            url = Some(u.to_string());
        } else if arg == "--out" || arg == "-o" || arg.starts_with("--out=") {
            eprintln!("reylo generate: --out is a flag of {}; a configured generator's options go in its command in .reylo.yaml (reylo generate --help)", generators::builtins("and"));
            return 2;
        } else if arg.starts_with('-') {
            eprintln!("reylo generate: unknown option {arg} (reylo generate --help)");
            return 2;
        } else {
            paths.push(arg.clone());
        }
    }

    // Check for duplicate `-g` names.
    for i in 0..selected.len() {
        if selected[i + 1..].iter().any(|other| other == &selected[i]) {
            eprintln!("reylo generate: generator `{}` was named more than once", selected[i]);
            return 2;
        }
    }

    if let Some(cmd) = adhoc_cmd {
        if cmd.is_empty() {
            eprintln!("reylo generate: -- needs a command to run, as reylo generate -- node scripts/gen.ts");
            return 2;
        }
        if !selected.is_empty() {
            eprintln!("reylo generate: -- <command> cannot be combined with -g / --generator (reylo generate --help)");
            return 2;
        }
        return generators::run(&[], &paths, url, Some(cmd));
    }

    generators::run(&selected, &paths, url, None)
}

/// `reylo generate:<name> [paths...] --out <file> [--url <url>]`: the built-in generator `name`.
pub(crate) fn builtin_command(name: &str, args: &[String]) -> i32 {
    let command = format!("reylo generate:{name}");
    let usage = match name {
        "typescript" => generate::USAGE,
        "rust-sqlx" => RUST_SQLX_USAGE,
        "rust-tokio-postgres" => RUST_TOKIO_POSTGRES_USAGE,
        "rust-tiberius" => RUST_TIBERIUS_USAGE,
        "rust-clickhouse" => RUST_CLICKHOUSE_USAGE,
        "blood" => blood::USAGE,
        "go" => {
            eprintln!("reylo: {}", generators::GO_MODULE);
            return 2;
        }
        _ => {
            eprintln!("reylo: unknown command {command}: the built-in generators are {}", generators::builtins("and"));
            return 2;
        }
    };
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{usage}");
        return 0;
    }
    let mut paths: Vec<String> = Vec::new();
    let mut out: Option<String> = None;
    let mut url: Option<String> = None;
    let mut namespace: Option<String> = None;
    let mut check = false;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag @ ("--out" | "--url"), value)) => (flag, Some(value.to_string())),
            Some((flag @ "--namespace", value)) if name == "blood" => (flag, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let slot = match flag {
            "--out" | "-o" => &mut out,
            "--url" => &mut url,
            "--namespace" if name == "blood" => &mut namespace,
            "--check" if name == "blood" => {
                check = true;
                continue;
            }
            _ if arg.starts_with('-') => {
                eprintln!("{command}: unknown option {arg} ({command} --help)");
                return 2;
            }
            _ => {
                paths.push(arg.clone());
                continue;
            }
        };
        match inline.or_else(|| rest.next().cloned()) {
            Some(value) if !value.is_empty() && !value.starts_with('-') => *slot = Some(value),
            _ => {
                let what = match flag {
                    "--url" => "a database URL",
                    "--namespace" => "a Blood namespace",
                    _ => "a file",
                };
                eprintln!("{command}: {flag} takes {what} ({command} --help)");
                return 2;
            }
        }
    }
    if name == "typescript" {
        return generate::run_typescript(&paths, out.as_deref(), url.as_deref());
    }
    if name == "blood" {
        return blood::run(&paths, out.as_deref(), url.as_deref(), namespace.as_deref(), check);
    }
    let Some(out_file) = out else {
        eprintln!("{command}: name the file to write with --out, as --out src/queries.rs ({command} --help)");
        return 2;
    };
    let generator = match name {
        "rust-tokio-postgres" => reylo_build::generate::rust_tokio_postgres(),
        "rust-tiberius" => reylo_build::generate::rust_tiberius(),
        "rust-clickhouse" => reylo_build::generate::rust_clickhouse(),
        _ => reylo_build::generate::rust_sqlx(),
    };
    let mut builder = generator.out(out_file);
    if let Some(u) = url {
        match named_url(&u) {
            Ok(resolved) => builder = builder.url(resolved),
            Err(why) => {
                eprintln!("{command}: {why} ({command} --help)");
                return 2;
            }
        }
    }
    for path in paths {
        builder = builder.input(path);
    }
    use reylo_migrate::commands::paint;
    let cwd = std::env::current_dir().unwrap_or_default();
    match builder.run() {
        Ok(written) => {
            for file in &written {
                let path = file.path.strip_prefix(&cwd).unwrap_or(&file.path).display();
                if file.changed {
                    println!("{} Wrote {path}", paint("green", "✓"));
                } else {
                    println!("{}", paint("dim", &format!("» No change to {path}")));
                }
            }
            0
        }
        Err(e) => {
            for line in e.to_string().lines() {
                eprintln!("{} {line}", Stream::Stderr.paint("bold red", "✗"));
            }
            if e.unreachable() { 2 } else { 1 }
        }
    }
}

/// The database `--url` names, as the generator reads it: a relative SQLite path in it is the
/// shell's, from the working directory, as `reylo analyze --url` reads one, so it is written out in
/// full, which no project's root then moves, and as its entries in `reylo/.cache/` are named, so that
/// it reads those of the project's own URL for the same file.
pub(crate) fn named_url(url: &str) -> Result<String, String> {
    match project::dialect_of(url) {
        None => return Err(format!(
            "--url names no database Reylo reads: it reads postgres://, postgresql://, mysql://, mariadb://, file: and sqlite: URLs, not {}",
            reylo_engine_core::url::sqlserver::scheme(url).map_or_else(|| "this one".to_string(), |scheme| format!("{scheme}:"))
        )),
        Some(reylo_engine_core::dialect::Dialect::Sqlite) => {}
        Some(_) => return Ok(url.to_string()),
    }
    let cwd = std::env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))?;
    let path = project::sqlite_name(url, &cwd).map_err(|why| format!("--url {url} is no SQLite file Reylo reads: {why}"))?;
    Ok(if path == ":memory:" { url.to_string() } else { reylo_engine_core::url::sqlite_url(&path, reylo_engine_core::url::query(url)) })
}

fn sql_command(args: &[String]) -> Result<i32, Stopped> {
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{SQL_USAGE}");
        return Ok(0);
    }
    let parsed = parse(args)?;
    if let Some(flag) = parsed.switches.first() {
        eprintln!("reylo sql doesn't take --{flag} (reylo sql --help)");
        return Ok(2);
    }
    if !parsed.drops.is_empty() || !parsed.renames.is_empty() || !parsed.schemas.is_empty() {
        return Err("takes only SQL, --file, --url and --format".to_string().into());
    }
    let format = match parsed.values.get("format") {
        Some(name) => match run_output::format_of(name) {
            Some(format) => format,
            None => {
                eprintln!("reylo sql: --format takes table, json or jsonl, not {name} (reylo sql --help)");
                return Ok(2);
            }
        },
        None => run_output::Format::Table,
    };
    let (opts, _) = settings(&parsed, SchemaRead::Never, false)?;
    let mut items: Vec<(String, String)> = parsed.rest.iter().map(|sql| (if sql.chars().count() > 60 { format!("{}…", sql.chars().take(57).collect::<String>()) } else { sql.clone() }, sql.clone())).collect();
    for f in &parsed.files {
        let sql = std::fs::read_to_string(Path::new(f)).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { format!("no file {f}") } else { format!("can't read {f}: {}", e.kind()) })?;
        items.push((f.clone(), analyze::unmarked(sql)));
    }
    if items.is_empty() {
        eprintln!("{SQL_USAGE}");
        return Ok(2);
    }
    if format == run_output::Format::Table {
        let mut log = print;
        return Ok(runtime().block_on(in_scope(&parsed, &opts, false, reylo_migrate::run_sql(&opts, &items, &mut log)))?);
    }
    // Standard output holds the rows alone, so what went wrong goes to standard error. A result
    // that can't be written as asked fails the command, and what runs is what the table's run runs.
    reylo_migrate::commands::lines_on_stderr();
    let terminal = std::io::stdout().is_terminal();
    let (mut shown, mut unwritten) = (false, false);
    let mut cut: Option<std::io::Error> = None;
    let mut write = |label: &str, tables: &[reylo_migrate::db::Table]| {
        let failed = |why: &str| {
            eprint(&reylo_migrate::commands::paint("bold red", &format!("✗ {label}")));
            eprint(&format!("  It ran, but {why}"));
        };
        for table in tables {
            match run_output::rendered(format, table, terminal) {
                Ok(text) if text.is_empty() => {}
                Ok(text) => {
                    // Two arrays a person reads are a blank line apart.
                    let text = if shown && terminal && format == run_output::Format::Json { format!("\n{text}") } else { text };
                    shown = true;
                    if cut.is_none() {
                        cut = reylo_migrate::terminal::try_println(&text).err();
                    }
                }
                Err(why) => {
                    failed(&why);
                    unwritten = true;
                }
            }
        }
    };
    let mut log = eprint;
    let code = runtime().block_on(in_scope(&parsed, &opts, false, reylo_migrate::run_sql_rows(&opts, &items, Some(&mut write), &mut log)))?;
    // A reader that closed the pipe has what it asked for.
    if let Some(e) = cut.filter(|e| e.kind() != std::io::ErrorKind::BrokenPipe) {
        return Err(format!("can't write to standard output: {e}").into());
    }
    Ok(if unwritten && code == 0 { 1 } else { code })
}

/// Runs a command in its project's scope: what `migrate.exclude` leaves out of every read, and, where
/// `--url` named the database, that name for each command it suggests that runs there: every one
/// after a development command (`development`), whose database is the development database.
async fn in_scope<F: std::future::Future>(args: &Args, opts: &Options, development: bool, f: F) -> F::Output {
    let f = reylo_migrate::exclude::scope(opts.exclude.clone(), f);
    match (args.values.contains_key("url"), development) {
        (true, true) => reylo_migrate::named_url(reylo_migrate::NamedUrl::Development, f).await,
        (true, false) => reylo_migrate::named_url(reylo_migrate::NamedUrl::Other, f).await,
        (false, _) => f.await,
    }
}

/// Wraps a database's [`reylo_engine::Program`] to answer the CLI's own requests (`emit`, the
/// TypeScript module emitter) over the same JSON-line channel as `reylo engine <database>`, without
/// changing `reylo-engine`'s crate or cache fingerprint.
struct CliProgram<P>(P);

impl<P: reylo_engine::Program> reylo_engine::Program for CliProgram<P> {
    fn call(&self, request: &str) -> String {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(request) {
            if v["op"] == "emit" {
                return ts_module::handle_emit(&v).to_string();
            }
        }
        self.0.call(request)
    }

    async fn serve(&mut self, request: &serde_json::Value) -> Option<serde_json::Value> {
        if request["op"] == "emit" {
            return Some(ts_module::handle_emit(request));
        }
        self.0.serve(request).await
    }

    async fn serve_runs(&mut self, requests: &[serde_json::Value]) -> Option<Vec<serde_json::Value>> {
        self.0.serve_runs(requests).await
    }

    fn fingerprint(&self) -> String {
        self.0.fingerprint()
    }
}

fn engine_command(args: &[String]) -> i32 {
    let call = args.get(1).map(String::as_str) == Some("call");
    match args.first().map(String::as_str) {
        Some("postgres") => reylo_engine::serve(CliProgram(reylo_engine::postgres::Postgres::default()), call),
        Some("mysql") => reylo_engine::serve(CliProgram(reylo_engine::mysql::Mysql::default()), call),
        Some("sqlite") => reylo_engine::serve(CliProgram(reylo_engine::sqlite::Sqlite::default()), call),
        Some("sqlserver") => reylo_engine::serve(CliProgram(reylo_engine::sqlserver::Sqlserver::default()), call),
        Some("clickhouse") => reylo_engine::serve(CliProgram(reylo_engine::clickhouse::Clickhouse::default()), call),
        other => {
            eprintln!("reylo engine: name a database: postgres, mysql, sqlite, clickhouse or sqlserver{}", other.map(|o| format!(" (not {o})")).unwrap_or_default());
            return 2;
        }
    }
    0
}

/// Has a write to standard output that finds its reader gone end the process with 0. A reader may
/// stop early (`reylo analyze src | head`, a pager that quits), which closes the pipe, and `print!`
/// panics on the next write, which aborts the process with a message about a broken pipe. Every
/// command prints with `print!`, the migrations' included, so the panic is the one place to catch
/// it; any other failed write still panics.
fn exit_when_stdout_closes() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info.payload_as_str().is_some_and(reader_gone) {
            std::process::exit(0);
        }
        before(info);
    }));
}

/// Whether a panic's message is `print!`'s own on a pipe whose reader closed: `EPIPE` on Unix, and
/// on Windows `ERROR_BROKEN_PIPE` (109) or `ERROR_NO_DATA` (232), which Rust reads as the same kind.
fn reader_gone(message: &str) -> bool {
    message.strip_prefix("failed printing to stdout: ").is_some_and(|why| why.starts_with("Broken pipe") || why.contains("(os error 109)") || why.contains("(os error 232)"))
}

/// Runs the `reylo` command on the process's arguments, and exits with its status. In a Rust
/// project whose `Cargo.lock` locks another version of the `reylo` crate, it runs that version's
/// binary instead (`matched`).
pub fn main() {
    exit_when_stdout_closes();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = matched::elsewhere(&args) {
        std::process::exit(code);
    }
    let color = std::env::var_os("NO_COLOR").is_none();
    Stream::Stdout.set_color(color && std::io::stdout().is_terminal());
    Stream::Stderr.set_color(color && std::io::stderr().is_terminal());
    // A spinner repaints its line on stderr, so it needs a terminal there that can, and none at all
    // where stdout goes elsewhere: a redirect or a pipe takes the output alone, as it always was.
    reylo_migrate::terminal::set_spinner(std::io::stdout().is_terminal() && std::io::stderr().is_terminal() && std::env::var("TERM").map_or(true, |t| t != "dumb"));
    // Every command runs on the engine's stack: what a command does with an analysis (its
    // descriptor, the JSON, the TypeScript and Rust it prints, the drop of it) walks the types as
    // deep as the statement nests, as the engine's own passes do, and the main thread has 1 MiB of
    // stack on Windows.
    let code = reylo_engine_core::stack::host(|| command(&args));
    std::process::exit(code);
}

fn sql(args: &[String]) -> i32 {
    sql_command(args).unwrap_or_else(|e| {
        eprintln!("reylo sql: {}", e.message);
        e.exit
    })
}

/// The command `args` names, run, and its exit status.
fn command(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None | Some("--help" | "-h" | "help") => {
            println!("{}", painted_usage("reylo"));
            0
        }
        Some("--version" | "-V") => {
            println!("reylo {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Some("analyze") => analyze::run(&args[1..]),
        Some("agent") => agent::run(&args[1..]),
        Some("lint") => lint::run(&args[1..]),
        Some("lsp") => lsp::run(&args[1..]),
        Some("engine") => engine_command(&args[1..]),
        // The shell a project file's `$(command)` runs in on Windows, for the type check's TypeScript
        // side: plumbing, as `engine` and `lsp` are.
        #[cfg(windows)]
        Some("shell") if args.get(1).is_some_and(|a| a == "-c") && args.len() == 3 => reylo_engine::shell::run(&args[2]),
        Some("play") => {
            eprintln!("reylo play: the playground runs from the reylo npm package: npx reylo play");
            2
        }
        Some("generate") => generate_command(&args[1..]),
        Some(command) if command.starts_with("generate:") => builtin_command(&command["generate:".len()..], &args[1..]),
        Some(group @ ("migrate" | "db")) => group_command(group, &args[1..]).unwrap_or_else(|e| {
            eprintln!("reylo {group}: {}", e.message);
            e.exit
        }),
        Some("run") => match scripts::run(&args[1..]) {
            Some(code) => code,
            // SQL was this command's first job.
            None => {
                let on = |style, text: &str| Stream::Stderr.paint(style, text);
                let has = |flag: &str| args.iter().any(|arg| arg.split('=').next() == Some(flag));
                let command = format!("reylo sql {}{}", if has("--url") { "--url <url> " } else { "" }, if has("--file") || has("-f") { "--file <path>" } else { "'<sql>'" });
                eprintln!("{} SQL has a command of its own, and a later version of this one won't take it\n  {}\n    {}", on("yellow", "!"), on("dim", "To run SQL:"), on("cyan", &command));
                sql(&args[1..])
            }
        },
        Some("sql") => sql(&args[1..]),
        Some(other) => {
            eprintln!("reylo: unknown command {other}\n\n{USAGE}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ci, drop_names, painted_usage, usage, COMMANDS, DB_USAGE, GENERATE_USAGE, MIGRATE_USAGE, RUST_CLICKHOUSE_USAGE, RUST_SQLX_USAGE, RUST_TIBERIUS_USAGE, RUST_TOKIO_POSTGRES_USAGE, SQL_USAGE, USAGE};

    #[test]
    fn every_help_fits_80_columns() {
        for help in [USAGE, GENERATE_USAGE, RUST_SQLX_USAGE, RUST_TOKIO_POSTGRES_USAGE, RUST_TIBERIUS_USAGE, RUST_CLICKHOUSE_USAGE, crate::generate::USAGE, crate::blood::USAGE, SQL_USAGE, MIGRATE_USAGE, DB_USAGE, crate::analyze::USAGE, crate::lint::USAGE, crate::lsp::USAGE, crate::agent::USAGE, crate::agent::DOCS_USAGE, crate::agent::SKILL_USAGE] {
            for line in help.lines() {
                assert!(line.chars().count() <= 80, "{line:?} is wider than 80 columns, which breaks mid-word in an 80-column terminal");
            }
        }
    }

    #[test]
    fn a_named_url_is_checked_and_a_relative_sqlite_path_read_from_the_working_directory() {
        let cwd = std::env::current_dir().unwrap();
        for url in ["file:x.db", "file:./x.db", "sqlite:.//./x.db"] {
            assert_eq!(super::named_url(url).unwrap(), format!("sqlite:{}", cwd.join("x.db").display()), "{url}");
        }
        // The URL's options go with it, which the type check passes to SQLite.
        assert_eq!(super::named_url("file:x.db?immutable=1").unwrap(), format!("sqlite:{}?immutable=1", cwd.join("x.db").display()));
        assert_eq!(super::named_url("postgres://h/db").unwrap(), "postgres://h/db");
        assert!(super::named_url("redis://x").is_err());
    }

    #[test]
    fn a_drop_list_splits_at_commas_outside_quoted_names() {
        assert_eq!(drop_names(r#"public.events."net.price,usd",archive.events."net.price,usd""#), [r#"public.events."net.price,usd""#, r#"archive.events."net.price,usd""#]);
        assert_eq!(drop_names("users.bio, tags,,"), ["users.bio", "tags"]);
        assert_eq!(drop_names("t.`a,b`,t.c"), ["t.`a,b`", "t.c"]);
    }

    #[test]
    fn ci_is_any_value_but_empty_false_or_0() {
        for (value, is) in [(None, false), (Some(""), false), (Some("false"), false), (Some("FALSE"), false), (Some("False"), false), (Some("0"), false), (Some("true"), true), (Some("1"), true), (Some("yes"), true), (Some("woodpecker"), true)] {
            assert_eq!(ci(value.map(std::ffi::OsStr::new)), is, "CI={value:?}");
        }
    }

    #[test]
    fn the_help_is_its_text_when_nothing_paints_it() {
        for group in ["migrate", "db", "reylo"] {
            assert_eq!(painted_usage(group), usage(group));
        }
    }

    #[test]
    fn each_group_lists_its_own_commands() {
        for command in COMMANDS {
            let (group, name) = command.split_once(' ').unwrap();
            let help = usage(group);
            assert!(help.contains(&format!("  {name}  ")) || help.contains(&format!("  {name} <")), "{command}");
            let other = usage(if group == "db" { "migrate" } else { "db" });
            assert!(!other.contains(&format!("  {name}  ")) && !other.contains(&format!("  {name} <")), "{command} is in the other group's help");
        }
    }
}
