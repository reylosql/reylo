//! Third-party code generators configured under `generators:` in `.reylo.yaml`, run by
//! `reylo generate` over one-shot NDJSON JSON-RPC 2.0 on stdio.
//!
//! Each generator receives the full `SchemaDescriptor` (with RTD `Type` on every column) and the
//! analyzed `QueryEntry[]` (with RTD `StatementDescriptor` on every query), writes its own files
//! directly relative to the project root, and replies with one JSON-RPC 2.0 response line.

use crate::analyze::{reported, untyped_params, Session};
use reylo_engine::project::{self, Project};
use reylo_engine::schema::{self, SchemaDescriptor};
use reylo_engine::Failure;
use reylo_engine_core::config::Generator;
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::types::{DialectVersion, StatementDescriptor};
use reylo_migrate::commands::paint;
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
    pub version: u32,
    pub reylo_version: &'static str,
    pub dialect: &'a DialectVersion,
    pub root: String,
    #[serde(skip_serializing_if = "is_false")]
    pub scoped: bool,
    pub schema: &'a SchemaDescriptor,
    pub queries: &'a [QueryEntry],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<&'a Map<String, Value>>,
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
}

/// The optional `result` payload a generator may return in its JSON-RPC 2.0 response.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GenerateResult {
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// A JSON-RPC 2.0 response line read from a generator's stdout.
#[derive(Debug, Deserialize)]
struct RpcResponse {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    result: Option<Value>,
    error: Option<RpcError>,
}

#[derive(Debug, Deserialize)]
struct RpcError {
    code: Option<i64>,
    message: String,
}

/// Runs either every configured generator or one named custom generator, optionally scoping
/// `queries` to matching paths/globs.
pub fn run(args: &[String]) -> i32 {
    let mut url: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--url" => match rest.next() {
                Some(value) => url = Some(value.clone()),
                None => {
                    eprintln!("reylo generate: --url takes a value");
                    return 2;
                }
            },
            _ if arg.starts_with("--url=") => url = Some(arg["--url=".len()..].to_string()),
            _ if arg.starts_with('-') => {
                eprintln!("reylo generate: unknown option {arg} (reylo generate --help)");
                return 2;
            }
            _ => positional.push(arg.clone()),
        }
    }

    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let env: HashMap<String, String> = std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
    let project = match Project::resolve(&cwd, env) {
        Ok(project) => project,
        Err(message) => {
            eprintln!("reylo generate: {message}");
            return 2;
        }
    };
    if let Some(notice) = project.notice() {
        eprintln!("reylo generate: {notice}");
    }

    // Resolve which configured generators to run and which positional args are query paths/globs.
    let (selected, paths): (Vec<(&str, &Generator)>, &[String]) = if let Some((first, tail)) = positional.split_first() {
        if let Some(gen) = project.config.generators.get(first.as_str()) {
            (vec![(first.as_str(), gen)], tail)
        } else if !project.config.generators.is_empty() && (reylo_build::files::is_glob(first) || cwd.join(first).exists()) {
            // Positional arg is a path or glob: run every configured generator scoped to those paths.
            (project.config.generators.iter().map(|(k, v)| (k.as_str(), v)).collect(), &positional)
        } else {
            let names = if project.config.generators.is_empty() {
                "typescript or rust-sqlx".to_string()
            } else {
                let mut available = vec!["typescript", "rust-sqlx"];
                available.extend(project.config.generators.keys().map(String::as_str));
                available.join(", ")
            };
            eprintln!("reylo generate: no generator {first}: use {names} (reylo generate --help)");
            return 2;
        }
    } else if project.config.generators.is_empty() {
        println!("{}", crate::GENERATE_USAGE);
        return 2;
    } else {
        (project.config.generators.iter().map(|(k, v)| (k.as_str(), v)).collect(), &[])
    };

    // Resolve the database URL and dialect.
    let given = url.is_some();
    let (url, source) = match url.map(|u| Ok(Some((u, "--url".to_string())))).unwrap_or_else(|| project.analysis_url()) {
        Ok(Some((u, s))) if !u.is_empty() => (u, s),
        Ok(_) => {
            eprintln!("reylo generate: {}", project.missing_url());
            return 2;
        }
        Err(message) => {
            eprintln!("reylo generate: {message}");
            return 2;
        }
    };
    let Some(dialect) = project::dialect_of(&url) else {
        eprintln!("reylo generate: Cannot tell the database from the URL ({source}): reylo reads postgres://, postgresql://, mysql://, sqlserver://, file: and sqlite: URLs, and for ClickHouse clickhouse+http:// or clickhouse+https://.");
        return 2;
    };
    let base = if given { cwd.clone() } else { project.root.clone() };
    if dialect == "sqlite" {
        if let Err(why) = project::sqlite_path(&url, &base) {
            eprintln!("reylo generate: Cannot read the SQLite URL {url} ({source}): {why}.");
            return 2;
        }
    }

    // Gather `.sql` files: either explicitly scoped via CLI args, or discovered under `project.root`
    // (excluding the project's `reylo/` directory, migrations, and build/dependency folders).
    let scoped = !paths.is_empty();
    let sql_paths = match discover_queries(&project, &cwd, &paths) {
        Ok(list) => list,
        Err(errors) => {
            for line in errors {
                eprintln!("{} {line}", paint("bold red", "✗"));
            }
            return 1;
        }
    };

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    rt.block_on(run_all(&project, &cwd, dialect, &url, given, &base, &sql_paths, scoped, &selected))
}

async fn open_session(project: &Project, dialect: &str, url: &str, given: bool, base: &Path) -> Result<Session, String> {
    match Session::open(dialect, url, base).await {
        Ok(session) => Ok(session),
        Err(Failure::Refused(_)) if !given && project.url_runs_command() => match project.analysis_url() {
            Ok(Some((fresh, _))) => Session::open(dialect, &fresh, base).await.map_err(|f| f.to_string()),
            Ok(None) => Err(project.missing_url()),
            Err(message) => Err(message),
        },
        Err(failure) => Err(failure.to_string()),
    }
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

#[allow(clippy::too_many_arguments)]
async fn run_all(
    project: &Project,
    cwd: &Path,
    dialect: &'static str,
    url: &str,
    given: bool,
    base: &Path,
    sql_paths: &[PathBuf],
    scoped: bool,
    selected: &[(&str, &Generator)],
) -> i32 {
    let mut session = match open_session(project, dialect, url, given, base).await {
        Ok(session) => session,
        Err(message) => {
            eprintln!("reylo generate: {message}");
            return 2;
        }
    };

    let dialect_version = DialectVersion { name: dialect.to_string(), version: session.version().to_string() };
    let engine_dialect = match dialect {
        "postgres" => Dialect::Postgres,
        "mysql" => Dialect::Mysql,
        "clickhouse" => Dialect::Clickhouse,
        "sqlserver" => Dialect::Sqlserver,
        _ => Dialect::Sqlite,
    };

    // 1. Analyze every query first; abort before invoking generators if any query fails.
    let mut queries = Vec::with_capacity(sql_paths.len());
    let mut has_errors = false;
    for path in sql_paths {
        let rel = shown(&project.root, path);
        let raw = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                eprintln!("{} cannot read {rel}: {e}", paint("bold red", "✗"));
                has_errors = true;
                continue;
            }
        };
        match session.analyze(&raw).await {
            Ok(analysis) => {
                let mut descriptor = analysis.descriptor(&raw, dialect_version.clone());
                if project.strict_params() && analysis.diagnostics.is_empty() {
                    descriptor.diagnostics.extend(untyped_params(&raw, &analysis, engine_dialect, project));
                }
                if !scoped && is_multi_statement(&descriptor) {
                    continue;
                }
                if !descriptor.diagnostics.is_empty() {
                    for line in reported(Some(&rel), &raw, &descriptor.diagnostics) {
                        eprintln!("{line}");
                    }
                    has_errors = true;
                    continue;
                }
                queries.push(QueryEntry { file: rel, raw, descriptor });
            }
            Err(failure @ (Failure::Unreachable(_) | Failure::Refused(_) | Failure::NotMysql(_))) => {
                eprintln!("reylo generate: {rel}: {failure}");
                return 2;
            }
            Err(Failure::Locked(message) | Failure::Error(message)) => {
                eprintln!("{} {rel}: {message}", paint("bold red", "✗"));
                has_errors = true;
            }
        }
    }
    if has_errors {
        return 1;
    }

    // 2. Introspect the schema once and share it across every generator.
    let schema = match read_schema(&mut session).await {
        Ok(schema) => schema,
        Err(failure) => {
            eprintln!("reylo generate: cannot read database schema: {failure}");
            return 2;
        }
    };

    // 3. Invoke each selected generator over one-shot NDJSON JSON-RPC 2.0 on stdio.
    let child_env = project.resolved_env();
    let root_str = project.root.to_string_lossy().into_owned();
    let mut failed = false;
    for &(name, generator) in selected {
        let params = GenerateParams {
            version: 1,
            reylo_version: env!("CARGO_PKG_VERSION"),
            dialect: &dialect_version,
            root: root_str.clone(),
            scoped,
            schema: &schema,
            queries: &queries,
            options: generator.options(),
        };
        match invoke_generator(name, generator.command(), &project.root, &child_env, &params) {
            Ok(result) => {
                for warning in &result.warnings {
                    eprintln!("{} {name}: {warning}", paint("yellow", "!"));
                }
                if result.files.is_empty() {
                    println!("{} {name}", paint("green", "✓"));
                } else {
                    for file in &result.files {
                        let p = Path::new(file);
                        let display = if p.is_absolute() { shown(cwd, p) } else { shown(cwd, &project.root.join(p)) };
                        println!("{} {name}: wrote {display}", paint("green", "✓"));
                    }
                }
            }
            Err(message) => {
                eprintln!("{} {name}: {message}", paint("bold red", "✗"));
                failed = true;
            }
        }
    }
    i32::from(failed)
}

/// Discovers `.sql` files to analyze: explicitly passed paths/globs when non-empty, else every
/// `.sql` file under `project.root` outside the project's `reylo/` directory (schema & migrations).
fn discover_queries(project: &Project, cwd: &Path, paths: &[String]) -> Result<Vec<PathBuf>, Vec<String>> {
    if !paths.is_empty() {
        return reylo_build::files::gather(paths, cwd);
    }
    let found = reylo_build::files::sql_files(".", &project.root).map_err(|e| vec![e])?;
    let reylo_dir = project.root.join(project.config.dir.as_deref().unwrap_or("reylo"));
    Ok(found.files.into_iter().filter(|p| !p.starts_with(&reylo_dir)).collect())
}

/// Whether a statement's diagnostics report a multi-statement file (such as a migration or schema
/// dump outside `reylo/`), which auto-discovery skips.
fn is_multi_statement(descriptor: &StatementDescriptor) -> bool {
    descriptor.diagnostics.iter().any(|d| {
        d.message.starts_with("A typed .sql file holds one statement and this one holds several")
            || d.message.starts_with("cannot insert multiple commands into a prepared statement")
    })
}

/// Spawns one generator command, writes a single NDJSON JSON-RPC 2.0 `generate` request line to
/// its stdin, reads one JSON-RPC 2.0 response line from its stdout, closes stdin and waits for
/// exit 0.
pub(crate) fn invoke_generator(
    name: &str,
    command: &[String],
    root: &Path,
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

    let mut child = Command::new(program)
        .args(args)
        .current_dir(root)
        .envs(env)
        .env("REYLO_PROJECT_ROOT", root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("cannot start `{program}`: {e}"))?;

    let mut stdin = child.stdin.take().ok_or_else(|| "cannot open generator stdin".to_string())?;
    let stdout = child.stdout.take().ok_or_else(|| "cannot open generator stdout".to_string())?;

    // Write the request on a separate thread so payloads larger than the OS pipe buffer never
    // deadlock if the generator starts writing before it finishes draining stdin, while keeping
    // stdin open until the response line arrives.
    let writer = std::thread::spawn(move || -> Result<std::process::ChildStdin, std::io::Error> {
        stdin.write_all(payload.as_bytes())?;
        stdin.flush()?;
        Ok(stdin)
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

    // Wait for the writer thread and drop stdin so the child sees EOF and exits cleanly.
    let write_res = writer.join().map_err(|_| "generator stdin writer panicked".to_string())?;
    drop(write_res);

    let status = child.wait().map_err(|e| format!("failed waiting for `{program}`: {e}"))?;

    let got_line = read_res.map_err(|e| format!("failed reading generator stdout: {e}"))?;
    if !got_line {
        return Err(if status.success() {
            "exited without writing a JSON-RPC response on stdout".to_string()
        } else {
            format!("exited with {}", describe_status(status))
        });
    }

    let response: RpcResponse = serde_json::from_str(line.trim()).map_err(|e| {
        let snippet: String = line.trim().chars().take(120).collect();
        format!("invalid JSON-RPC response on stdout ({e}); got `{snippet}` (generators must write logs to stderr, not stdout)")
    })?;

    if let Some(id) = &response.id {
        if id != &Value::from(1) {
            return Err(format!("unexpected JSON-RPC response id {id} (expected 1)"));
        }
    }
    if let Some(err) = response.error {
        return Err(match err.code {
            Some(code) => format!("{} (code {code})", err.message),
            None => err.message,
        });
    }
    if !status.success() {
        return Err(format!("exited with {}", describe_status(status)));
    }
    let result_val = response.result.ok_or_else(|| "JSON-RPC response had neither `result` nor `error`".to_string())?;
    let parsed: GenerateResult = if result_val.is_null() {
        GenerateResult::default()
    } else {
        serde_json::from_value(result_val).map_err(|e| format!("invalid `result` in JSON-RPC response: {e}"))?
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
    use reylo_engine::schema::{DialectExtras, SchemaDescriptor};

    fn sample_schema() -> SchemaDescriptor {
        SchemaDescriptor {
            dialect: DialectVersion { name: "sqlite".into(), version: "3.53.0".into() },
            default_schema: Some("main".into()),
            tables: Vec::new(),
            types: Vec::new(),
            extras: Some(DialectExtras::Sqlite { triggers: Vec::new() }),
        }
    }

    #[test]
    fn invokes_ndjson_jsonrpc_generator_and_parses_result() {
        let dir = std::env::temp_dir().join(format!("reylo-gen-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let schema = sample_schema();
        let dialect = schema.dialect.clone();
        let mut opts = Map::new();
        opts.insert("out".into(), Value::String("out.txt".into()));
        let params = GenerateParams {
            version: 1,
            reylo_version: "0.10.0",
            dialect: &dialect,
            root: dir.to_string_lossy().into_owned(),
            scoped: false,
            schema: &schema,
            queries: &[],
            options: Some(&opts),
        };
        // A tiny cross-platform shell-less command: read one line via python3 or sh.
        #[cfg(unix)]
        let cmd = vec![
            "sh".to_string(),
            "-c".to_string(),
            r#"read -r line; printf '{"jsonrpc":"2.0","id":1,"result":{"files":["out.txt"],"warnings":["heads up"]}}\n'"#.to_string(),
        ];
        #[cfg(unix)]
        {
            let res = invoke_generator("demo", &cmd, &dir, &HashMap::new(), &params).unwrap();
            assert_eq!(res.files, vec!["out.txt"]);
            assert_eq!(res.warnings, vec!["heads up"]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn surfaces_jsonrpc_errors_and_stdout_corruption() {
        let dir = std::env::temp_dir();
        let schema = sample_schema();
        let dialect = schema.dialect.clone();
        let params = GenerateParams {
            version: 1,
            reylo_version: "0.10.0",
            dialect: &dialect,
            root: dir.to_string_lossy().into_owned(),
            scoped: false,
            schema: &schema,
            queries: &[],
            options: None,
        };
        #[cfg(unix)]
        {
            let err_cmd = vec![
                "sh".to_string(),
                "-c".to_string(),
                r#"read -r line; printf '{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"boom"}}\n'"#.to_string(),
            ];
            let err = invoke_generator("bad", &err_cmd, &dir, &HashMap::new(), &params).unwrap_err();
            assert!(err.contains("boom"), "{err}");

            let noisy_cmd = vec!["sh".to_string(), "-c".to_string(), r#"read -r line; echo "hello from console.log""#.to_string()];
            let err = invoke_generator("noisy", &noisy_cmd, &dir, &HashMap::new(), &params).unwrap_err();
            assert!(err.contains("stderr"), "{err}");
        }
    }
}
