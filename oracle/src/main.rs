//! The engine against live databases.
//!
//! A case is a directory: `setup.sql` builds a schema, every other `.sql` file is one statement,
//! and `expected.txt` holds one line per statement in the form this tool prints. A directory with
//! no `expected.txt`, such as the parity check's statements, is checked for soundness alone. A Postgres case
//! runs in a database of its own, created on the server `--url` names and dropped afterwards, so
//! the server must be a throwaway one: cases create collations, operators and roles. A case whose
//! `dialect` file says `sqlite` runs in a fresh SQLite file instead, on libSQL's engine (Turso's
//! fork of SQLite, `libsql.rs`) where the case also has a `libsql` file. A case whose `dialect` file
//! says `mysql` runs in a database of its own on the MySQL server `--mysql-url` (or
//! `ORACLE_MYSQL_URL`) names, also a throwaway one, which it refuses on port 3306; how its host
//! answers the engine and how its runs are isolated is in `mysql.rs`. A case's `min_version` file
//! holds versions (a `server_version_num`, such as `180000`, or for MySQL the version as one
//! number, such as `80400`): a line with a version alone skips the case on an older server, and a
//! line `<file> <version>` skips that statement there, whose lines in the case's files are then not
//! compared. Where a server of an older series answers a statement differently and the analysis is
//! right for it, the case's `expected-<series>.txt` (`expected-14.txt`, `expected-8.0.txt`) holds
//! that statement's line, which stands in for its line of `expected.txt` on that series, so a line
//! blessed into `expected.txt` holds on every series that has no line of its own for the statement;
//! `unchecked-<series>.txt` and `errors-<series>.txt` stand in whole for the others. `--bless` writes
//! the file a run is compared with, on such a series only the lines that differ from `expected.txt`. A MySQL case's `sql_mode`
//! file sets its sessions' `sql_mode`. A case whose `dialect` file says `clickhouse` runs in
//! databases of its own on the ClickHouse server whose HTTP interface `--clickhouse-url` (or
//! `ORACLE_CLICKHOUSE_URL`) names, a throwaway one too, which it refuses on ports 8123 and 8443;
//! its `min_version` is the server's version as one number (260900 for 26.9) and its series the
//! release (`26.9`); what its runs check is in `clickhouse.rs`.
//! A case whose `dialect` file says `sqlserver` runs in a database of its own on the SQL Server
//! `--sqlserver-url` (or `ORACLE_SQLSERVER_URL`) names, a throwaway one too, which it refuses on port
//! 1433, and its `min_version` is the server's major version (16 for 2022); how its runs bind and are
//! isolated is in `sqlserver.rs`.
//!
//!   cargo run -p reylo-oracle -- --url postgres://postgres@localhost:25432/postgres oracle/cases
//!   cargo run -p reylo-oracle -- --mysql-url mysql://root@127.0.0.1:33411/mysql oracle/cases/mysql_types
//!   cargo run -p reylo-oracle -- --sqlserver-url 'sqlserver://sa:…@127.0.0.1:14333/master?trustServerCertificate=true' oracle/cases/sqlserver_types
//!   cargo run -p reylo-oracle -- --clickhouse-url http://127.0.0.1:28123 oracle/cases/clickhouse_types
//!   cargo run -p reylo-oracle -- --url … --bless oracle/cases/not_null   # rewrite expected.txt
//!   cargo run -p reylo-oracle -- --url … --analyses old.json oracle/cases  # check other answers
//!   cargo run -p reylo-oracle -- --url … --dump new.json oracle/cases      # write the answers
//!   cargo run -p reylo-oracle -- --url … --strict-coverage oracle/cases    # fail on a statement that never ran
//!   cargo run -p reylo-oracle -- --url … --timeout 2000 oracle/cases       # milliseconds per run
//!   cargo run -p reylo-oracle -- --url … --mutate oracle/mutations.json oracle/cases  # each check can fail
//!
//! Each Postgres and MySQL statement is analyzed again under other session settings, and a case
//! whose analysis changes fails: a descriptor never turns on the session.
//!
//! A run with a Postgres case also holds every built-in overload, on its server, of the operators,
//! functions and casts the rules read to `oracle/overloads.txt`, and fails on one the file does not
//! list (`overloads.rs`); `--bless` adds them, noted unchecked until they are read.
//!
//! `--analyses` names a JSON object of analyses keyed `<case>/<file>`, which the seeding checks
//! in place of the engine's own: how a check that passes shows it can fail, run on the answers of
//! an engine that had a defect. `--dump` writes that object, for the cases of every dialect.
//!
//! `--mutate` names a JSON array of mutations, which shows that each check the oracle makes can
//! fail: each entry names a statement (`statement`, as `<case>/<file>`), a JSON pointer into the
//! engine's fresh analysis of it (`pointer`), the value put there (`value`), and a text that a
//! problem the oracle then reports holds (`problem`); `check` says which check it is for. Of the
//! cases named, each one an entry names is built, its statements of an entry analyzed and changed,
//! and the changed analyses checked as any other, each under its own name; the run fails unless
//! every entry's problem is reported. A case of the file's `cases` directory that no named case is
//! (another shard's) is left for its own run.
//!
//! Every run of a statement is bounded: 5000 milliseconds, or `--timeout`, or the number in the
//! case's `timeout` file, which wins. A run the timeout stopped is evidence of nothing.
//!
//! A statement that failed or timed out under every assignment of its parameters, over every
//! seeded state, was checked for nothing. Each case prints how many of its statements never ran,
//! and each one's first error, under `UNCHECKED`; the run's last lines count them. A case's
//! `unchecked.txt` holds those lines: the statements a case means not to run (the timeout, a type
//! no value is seeded for), or no line at all where a case is about statements that must run. It
//! is compared like `expected.txt`, a difference fails the case, and `--bless` rewrites it where
//! it exists or a statement never ran. `--strict-coverage` also fails every case with a statement
//! that never ran and no `unchecked.txt`, which is how a set of statements from elsewhere shows
//! what the oracle did not check.
//!
//! Each statement goes through the engine's replay exactly as a host runs it: the describe comes
//! from the extended protocol (on MySQL a server-side prepare) and every catalog query runs on
//! the case's database. A catalog query that fails is a failure of the case, never an empty answer.
//!
//! Where an analysis narrows the errors its statement may raise (it runs only its database's own
//! code), every error a run raises must be one its database defines, naming only what the
//! narrowing lists. A case's `errors.txt`, where it has one, holds each statement's narrowing, and
//! is compared and blessed like `expected.txt`.
//!
//! Every parameter's and column's type an analysis gives holds to the format's own rules: it is a
//! `Type` of the format's JSON Schema, reads as the format's type and writes again as the same JSON,
//! and passes the validity rules of spec/README.md (`validity.rs`). A type that breaks one fails its
//! case.

mod clickhouse;
mod errors;
mod generate;
mod libsql;
mod mysql;
mod overloads;
mod reads;
mod replay;
mod seed;
mod sqlserver;
mod validity;
mod written;

use reylo_engine_core::types::Type;
use reylo_engine::AnswerCache;
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use tokio_postgres::{Client, Config, NoTls};

/// The stack the oracle runs on. A descriptor is as deep as its statement nests (a JSON shape 495
/// levels deep in `deep_statements`), and reading one back through serde, which buffers each level
/// of a flattened kind, takes more than a main thread's 8 MiB in an unoptimized build. Reserved
/// address space: only the pages a deep descriptor touches are backed by memory.
const STACK_BYTES: usize = 256 << 20;

fn main() -> ExitCode {
    let oracle = std::thread::Builder::new().name("oracle".into()).stack_size(STACK_BYTES).spawn(|| tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("the oracle's runtime starts").block_on(oracle()));
    oracle.expect("the oracle's thread starts").join().unwrap_or(ExitCode::FAILURE)
}

async fn oracle() -> ExitCode {
    // Generated statements (`generate/`), drawn and shrunk rather than read from cases.
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "--generate" || a == "--sweep") {
        return generate::main(&raw).await;
    }
    let mut url = std::env::var("ORACLE_URL").ok();
    let mut mysql_url = std::env::var("ORACLE_MYSQL_URL").ok();
    let mut sqlserver_url = std::env::var("ORACLE_SQLSERVER_URL").ok();
    let mut clickhouse_url = std::env::var("ORACLE_CLICKHOUSE_URL").ok();
    let mut bless = false;
    let mut keep = false;
    let mut strict_coverage = false;
    let mut replay: Option<String> = None;
    let mut mysqld: Option<PathBuf> = None;
    let mut timeout_ms: u64 = 5000;
    let mut given = Map::new();
    let mut dump: Option<PathBuf> = None;
    let mut mutate: Option<PathBuf> = None;
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => url = args.next(),
            "--mysql-url" => mysql_url = args.next(),
            "--sqlserver-url" => sqlserver_url = args.next(),
            "--clickhouse-url" => clickhouse_url = args.next(),
            "--bless" => bless = true,
            "--keep" => keep = true,
            "--strict-coverage" => strict_coverage = true,
            "--replay" => replay = args.next(),
            "--mysqld" => mysqld = args.next().map(PathBuf::from),
            "--timeout" => match args.next().and_then(|ms| ms.parse::<u64>().ok()).filter(|ms| *ms > 0) {
                Some(ms) => timeout_ms = ms,
                None => {
                    eprintln!("--timeout takes a number of milliseconds");
                    return ExitCode::from(2);
                }
            },
            "--dump" => dump = args.next().map(PathBuf::from),
            "--mutate" => mutate = args.next().map(PathBuf::from),
            "--analyses" => {
                let path = args.next().unwrap_or_default();
                match fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
                    Some(Value::Object(map)) => given = map,
                    _ => {
                        eprintln!("--analyses {path}: not a JSON object of analyses");
                        return ExitCode::from(2);
                    }
                }
            }
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    // A database's own test suite, replayed: `replay/`.
    if let Some(database) = replay {
        let outcome = match (database.as_str(), paths.as_slice()) {
            ("sqlite", _) => Ok(replay::sqlite::run(&paths, timeout_ms)),
            ("postgres", [regress]) => match &url {
                Some(url) => replay::postgres::run(url, regress, timeout_ms).await,
                None => Err("--replay postgres runs on the server --url names".to_string()),
            },
            ("mysql", _) => match &mysqld {
                Some(mysqld) => replay::mysql::run(mysqld, &paths, timeout_ms).await,
                None => Err("--replay mysql runs on a server it starts from --mysqld <path to mysqld>".to_string()),
            },
            _ => Err("--replay takes postgres, sqlite or mysql, and the suite's directory: postgres's src/test/regress alone".to_string()),
        };
        return match outcome {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::from(2)
            }
        };
    }
    let cases = cases(&paths);
    if cases.is_empty() {
        eprintln!("no cases: name a case directory, or a directory of them");
        return ExitCode::from(2);
    }
    if let Some(file) = mutate {
        return mutations(&file, &cases, url.as_deref(), mysql_url.as_deref(), clickhouse_url.as_deref(), sqlserver_url.as_deref(), timeout_ms).await;
    }
    let mut failed = 0;
    let mut never_ran = 0;
    let mut unnamed = 0;
    let mut dumped = Map::new();
    let mut admin: Option<(Client, String, i32)> = None;
    let mut mysql_server: Option<mysql::Server> = None;
    let mut sqlserver_server: Option<sqlserver::Server> = None;
    let mut clickhouse_server: Option<clickhouse::Server> = None;
    for case in &cases {
        let dialect = fs::read_to_string(case.join("dialect")).map(|s| s.trim().to_string()).unwrap_or_else(|_| "postgres".into());
        let timeout_ms = fs::read_to_string(case.join("timeout")).ok().and_then(|s| s.trim().parse::<u64>().ok()).filter(|ms| *ms > 0).unwrap_or(timeout_ms);
        let (min, statement_mins) = min_versions(case);
        let mut on = On::default();
        let outcome = if dialect == "sqlite" {
            run_sqlite(case, timeout_ms, &given, &mut dumped)
        } else if dialect == "mysql" {
            if mysql_server.is_none() {
                let Some(url) = mysql_url.as_deref() else {
                    eprintln!("a MySQL case needs --mysql-url (or ORACLE_MYSQL_URL): a throwaway server, never a shared one");
                    return ExitCode::from(2);
                };
                match mysql::connect(url).await {
                    Ok(server) => mysql_server = Some(server),
                    Err(e) => {
                        eprintln!("cannot connect to {url}: {e}");
                        return ExitCode::from(2);
                    }
                }
            }
            let server = mysql_server.as_mut().expect("connected above");
            if (server.version as i32) < min {
                println!("{}: skipped (server {} < {min})", case.display(), server.version);
                continue;
            }
            let v = server.version as i32;
            on = On::new(case, format!("{}.{}", v / 10000, v / 100 % 100), v, statement_mins);
            mysql::run(case, server, keep, timeout_ms, &given, &mut dumped, on.statements(case)).await
        } else if dialect == "sqlserver" {
            if sqlserver_server.is_none() {
                let Some(url) = sqlserver_url.as_deref() else {
                    eprintln!("a SQL Server case needs --sqlserver-url (or ORACLE_SQLSERVER_URL): a throwaway server, never a shared one");
                    return ExitCode::from(2);
                };
                match sqlserver::connect(url).await {
                    Ok(server) => sqlserver_server = Some(server),
                    Err(e) => {
                        eprintln!("cannot connect to the SQL Server: {e}");
                        return ExitCode::from(2);
                    }
                }
            }
            let server = sqlserver_server.as_mut().expect("connected above");
            if server.version < min {
                println!("{}: skipped (server {} < {min})", case.display(), server.version);
                continue;
            }
            on = On::new(case, server.version.to_string(), server.version, statement_mins);
            sqlserver::run(case, server, keep, timeout_ms, &given, &mut dumped, on.statements(case)).await
        } else if dialect == "clickhouse" {
            if clickhouse_server.is_none() {
                let Some(url) = clickhouse_url.as_deref() else {
                    eprintln!("a ClickHouse case needs --clickhouse-url (or ORACLE_CLICKHOUSE_URL): a throwaway server, never a shared one");
                    return ExitCode::from(2);
                };
                match clickhouse::connect(url) {
                    Ok(server) => clickhouse_server = Some(server),
                    Err(e) => {
                        eprintln!("cannot connect to the ClickHouse server: {e}");
                        return ExitCode::from(2);
                    }
                }
            }
            let server = clickhouse_server.as_mut().expect("connected above");
            if server.version < min {
                println!("{}: skipped (server {} < {min})", case.display(), server.version);
                continue;
            }
            let v = server.version;
            on = On::new(case, format!("{}.{}", v / 10000, v / 100 % 100), v, statement_mins);
            clickhouse::run(case, server, keep, timeout_ms, &given, &mut dumped, on.statements(case))
        } else {
            if admin.is_none() {
                let Some(url) = url.as_deref() else {
                    eprintln!("a Postgres case needs --url (or ORACLE_URL): a throwaway server, never a shared one");
                    return ExitCode::from(2);
                };
                match connect_admin(url).await {
                    Ok(a) => admin = Some(a),
                    Err(e) => {
                        eprintln!("cannot connect to {url}: {e}");
                        return ExitCode::from(2);
                    }
                }
                // Once a run, on the first Postgres case: every built-in overload the rules read.
                match overloads::check(&admin.as_ref().expect("connected above").0, bless).await {
                    Ok(true) => {}
                    Ok(false) => failed += 1,
                    Err(e) => {
                        eprintln!("{e}");
                        return ExitCode::from(2);
                    }
                }
            }
            let (client, config, version) = admin.as_ref().expect("connected above");
            if *version < min {
                println!("{}: skipped (server {version} < {min})", case.display());
                continue;
            }
            on = On::new(case, (version / 10000).to_string(), *version, statement_mins);
            run_postgres(case, client, config, &on, keep, timeout_ms, &given, &mut dumped).await
        };
        if bless && !on.skipped.is_empty() {
            println!("{}: FAILED: not blessed, since --bless would drop the lines of the statement(s) min_version skips on this server", case.display());
            failed += 1;
            continue;
        }
        // Every type the case's statements were given holds to the format's rules, whatever else
        // fails the case.
        let files: Vec<String> = on.statements(case).into_iter().map(|(file, _)| file).collect();
        let typed = validity::check(case, &files, &dumped);
        match outcome {
            Ok((lines, unchecked)) => {
                never_ran += unchecked.len();
                if !bless && !on.path(case, "unchecked").is_file() {
                    unnamed += unchecked.len();
                }
                print_unchecked(case, lines.len(), &unchecked);
                // Every verdict is printed, whichever fails the case.
                let matched = check(case, &lines, bless, &on);
                let narrowed = errors::check(case, &errors::lines(case, &files, &dumped), bless, &on);
                if !coverage(case, &unchecked, bless, strict_coverage, &on) || !matched || !narrowed || !typed {
                    failed += 1;
                }
            }
            Err(e) => {
                println!("{}: FAILED: {e}", case.display());
                failed += 1;
            }
        }
    }
    if let Some(path) = dump {
        fs::write(&path, serde_json::to_string_pretty(&Value::Object(dumped)).unwrap_or_default()).expect("the --dump file is writable");
    }
    if never_ran > 0 {
        println!("{never_ran} statement(s) never ran and were checked for nothing, {unnamed} of them in a case with no unchecked.txt{}", if strict_coverage && unnamed > 0 { ", which --strict-coverage fails" } else { "" });
    }
    println!("{} case(s), {failed} failed; {} run(s) made again without the rows their reads leave out", cases.len(), reads::compared());
    if failed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// The case directories under `paths`: a directory with a `setup.sql` is a case, and any other
/// directory is searched one level down.
fn cases(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        if path.join("setup.sql").is_file() {
            out.push(path.clone());
        } else if let Ok(entries) = fs::read_dir(path) {
            let mut dirs: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.join("setup.sql").is_file()).collect();
            dirs.sort();
            out.extend(dirs);
        }
    }
    out
}

/// A case's `min_version` file: the version a line holds alone, below which the case is skipped,
/// and each `<file> <version>` line, below which that statement is.
fn min_versions(case: &Path) -> (i32, Vec<(String, i32)>) {
    let names: Vec<String> = statements(case).into_iter().map(|(file, _)| file).collect();
    let text = fs::read_to_string(case.join("min_version")).unwrap_or_default();
    parse_min_versions(&text, &names).unwrap_or_else(|e| panic!("{}: {e}", case.display()))
}

/// `min_version`'s text, read against the case's statements: a line that names none of them
/// would skip nothing, on any server, so it is refused.
fn parse_min_versions(text: &str, statements: &[String]) -> Result<(i32, Vec<(String, i32)>), String> {
    let mut min = 0;
    let mut skipped = Vec::new();
    for line in text.lines() {
        match line.split_whitespace().collect::<Vec<_>>()[..] {
            [version] => min = version.parse().unwrap_or(0),
            [file, version] if statements.iter().any(|s| s == file) => skipped.push((file.to_string(), version.parse().unwrap_or(0))),
            [file, _] => return Err(format!("min_version names {file}, which is no statement of the case")),
            _ => {}
        }
    }
    Ok((min, skipped))
}

/// The server a case runs on, as the case's files see it: its series, whose own files stand in
/// for the case's where it has them, and the statements `min_version` skips on it.
#[derive(Default)]
struct On {
    series: Option<String>,
    skipped: Vec<String>,
}

impl On {
    fn new(case: &Path, series: String, version: i32, statement_mins: Vec<(String, i32)>) -> On {
        let skipped: Vec<String> = statement_mins.into_iter().filter(|(_, min)| version < *min).map(|(file, _)| file).collect();
        if !skipped.is_empty() {
            println!("{}: note: skipped on server {version}, below their min_version: {}", case.display(), skipped.join(", "));
        }
        On { series: Some(series), skipped }
    }

    /// The case's statements that run on this server.
    fn statements(&self, case: &Path) -> Vec<(String, String)> {
        statements(case).into_iter().filter(|(file, _)| !self.skipped.contains(file)).collect()
    }

    /// The case's `<name>-<series>.txt` where it has one, else its `<name>.txt`.
    fn path(&self, case: &Path, name: &str) -> PathBuf {
        self.series.as_ref().map(|series| case.join(format!("{name}-{series}.txt"))).filter(|path| path.is_file()).unwrap_or_else(|| case.join(format!("{name}.txt")))
    }

    /// The case's `expected-<series>.txt` on this series, where it has one.
    fn series_expected(&self, case: &Path) -> Option<PathBuf> {
        self.series.as_ref().map(|series| case.join(format!("expected-{series}.txt"))).filter(|path| path.is_file())
    }

    /// The names of the case's `expected-<series>.txt` files of other series, which a run here leaves as they are.
    fn left(&self, case: &Path) -> Vec<String> {
        let own = self.series_expected(case);
        let files = fs::read_dir(case).into_iter().flatten().filter_map(|e| Some(e.ok()?.path())).filter(|path| own.as_ref() != Some(path));
        let mut names: Vec<String> = files.filter_map(|path| Some(path.file_name()?.to_str()?.to_string())).filter(|name| name.starts_with("expected-") && name.ends_with(".txt")).collect();
        names.sort();
        names
    }

    /// The text of the case's file `name` without the lines of the statements skipped here, or
    /// None where the case has no such file: for `expected`, its `expected.txt` with the lines of
    /// the series' own file in place of the same statements'.
    fn read(&self, case: &Path, name: &str) -> Option<String> {
        let text = match (name, self.series_expected(case)) {
            ("expected", Some(series)) => overlay(&fs::read_to_string(case.join("expected.txt")).unwrap_or_default(), &fs::read_to_string(series).ok()?),
            _ => fs::read_to_string(self.path(case, name)).ok()?,
        };
        if self.skipped.is_empty() {
            return Some(text);
        }
        let skipped = |line: &str| self.skipped.iter().any(|file| line.strip_prefix(file.as_str()).is_some_and(|rest| rest.starts_with(": ")));
        Some(text.lines().filter(|line| !skipped(line)).map(|line| format!("{line}\n")).collect())
    }
}

/// The statements of a case, by file name.
fn statements(case: &Path) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = fs::read_dir(case)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "sql") && p.file_name().is_some_and(|n| n != "setup.sql"))
                .filter_map(|p| Some((p.file_name()?.to_string_lossy().to_string(), fs::read_to_string(&p).ok()?)))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

/// The statement a line of an `expected.txt` is the analysis of: its file's name.
fn statement_of(line: &str) -> &str {
    line.split_once(": ").map_or(line, |(file, _)| file)
}

/// `base`'s lines, each statement's replaced by its line in `over` where that has one, and each
/// line of `over` whose statement `base` lacks before the first line whose statement sorts after
/// it, as a run orders its statements by file name.
fn overlay(base: &str, over: &str) -> String {
    let over: Vec<&str> = over.lines().collect();
    let base: Vec<&str> = base.lines().collect();
    let mut out: Vec<&str> = base.iter().map(|line| *over.iter().find(|o| statement_of(o) == statement_of(line)).unwrap_or(line)).collect();
    for extra in over.iter().filter(|o| !base.iter().any(|line| statement_of(line) == statement_of(o))) {
        let at = out.iter().position(|line| statement_of(line) > statement_of(extra)).unwrap_or(out.len());
        out.insert(at, extra);
    }
    out.iter().map(|line| format!("{line}\n")).collect()
}

/// The lines of `actual` that `base` does not hold as they are: what a series' own file keeps.
fn differing(base: &str, actual: &[String]) -> String {
    let base: Vec<&str> = base.lines().collect();
    actual.iter().filter(|line| !base.contains(&line.as_str())).map(|line| format!("{line}\n")).collect()
}

/// A case file's text from its lines, each ended by a newline: nothing for no lines.
pub(crate) fn text_of(lines: &[String]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

/// Whether a case file's text holds exactly these lines, whatever ends its last one: both sides
/// are read as the file's physical lines, since a line may hold a newline of its own.
pub(crate) fn holds(text: &str, lines: &[String]) -> bool {
    text.lines().eq(text_of(lines).lines())
}

/// Compare a case's lines with its `expected.txt`, or write them there under `--bless`: on a series
/// with its own `expected-<series>.txt`, write there the lines that differ from `expected.txt`.
fn check(case: &Path, lines: &[String], bless: bool, on: &On) -> bool {
    let actual = text_of(lines);
    if bless {
        let moved = on.read(case, "expected").is_some_and(|text| !holds(&text, lines));
        match on.series_expected(case) {
            Some(series) => fs::write(series, differing(&fs::read_to_string(case.join("expected.txt")).unwrap_or_default(), lines)).expect("the series' expected file is writable"),
            None => fs::write(case.join("expected.txt"), &actual).expect("expected.txt is writable"),
        }
        println!("{}: blessed {} statement(s)", case.display(), lines.len());
        if let (true, left @ [_, ..]) = (moved, on.left(case).as_slice()) {
            println!("{}: note: {} not blessed: only a server of that series can", case.display(), left.join(", "));
        }
        return true;
    }
    let Some(expected) = on.read(case, "expected") else {
        println!("{}: sound ({} statement(s), no expected.txt)", case.display(), lines.len());
        return true;
    };
    if holds(&expected, lines) {
        println!("{}: ok ({} statement(s))", case.display(), lines.len());
        return true;
    }
    println!("{}: MISMATCH", case.display());
    let want: Vec<&str> = expected.lines().collect();
    for line in lines {
        if !want.contains(&line.as_str()) {
            println!("  + {line}");
        }
    }
    for line in &want {
        if !lines.iter().any(|l| l == line) {
            println!("  - {line}");
        }
    }
    false
}

/// Compare the statements of a case that never ran with its `unchecked.txt`, or write them there
/// under `--bless`. Without that file a statement that never ran fails the case under
/// `--strict-coverage` alone.
fn coverage(case: &Path, unchecked: &[String], bless: bool, strict: bool, on: &On) -> bool {
    let path = on.path(case, "unchecked");
    if bless {
        // An empty unchecked.txt says that every statement of the case ran, and stays.
        if !unchecked.is_empty() || path.is_file() {
            fs::write(&path, unchecked.iter().map(|line| format!("{line}\n")).collect::<String>()).expect("unchecked.txt is writable");
        }
        return true;
    }
    let Some(expected) = on.read(case, "unchecked") else {
        if strict && !unchecked.is_empty() {
            println!("{}: FAILED: --strict-coverage, and no unchecked.txt names the {} statement(s) that never ran", case.display(), unchecked.len());
            return false;
        }
        return true;
    };
    let want: Vec<&str> = expected.lines().collect();
    if want == unchecked {
        return true;
    }
    println!("{}: MISMATCH (unchecked.txt)", case.display());
    for line in unchecked {
        if !want.contains(&line.as_str()) {
            println!("  + {line}");
        }
    }
    for line in &want {
        if !unchecked.iter().any(|l| l == line) {
            println!("  - {line}");
        }
    }
    false
}

/// The statements of a case that never ran, each with its first error.
fn print_unchecked(case: &Path, statements: usize, unchecked: &[String]) {
    if !unchecked.is_empty() {
        println!("{}: UNCHECKED: {} of {statements} statement(s) never ran, so nothing about them was checked:", case.display(), unchecked.len());
        for line in unchecked {
            println!("    {line}");
        }
    }
}

/// What a case's seeding found: its notes are printed, a contradiction fails the case, and the
/// statements that never ran come back as the lines `unchecked.txt` holds.
fn seeded(case: &Path, statements: usize, report: seed::Report) -> Result<Vec<String>, String> {
    for note in &report.notes {
        println!("{}: note: {note}", case.display());
    }
    let unchecked: Vec<String> = report.unchecked.iter().map(|(file, why)| format!("{file}: {why}")).collect();
    if !report.problems.is_empty() {
        // The case fails here, and what never ran is said all the same.
        print_unchecked(case, statements, &unchecked);
        return Err(format!("{} value(s) contradict the types:\n    {}", report.problems.len(), report.problems.join("\n    ")));
    }
    Ok(unchecked)
}

// ---------------------------------------------------------------------------------------------
// Postgres
// ---------------------------------------------------------------------------------------------

async fn connect(config: &Config) -> Result<Client, String> {
    let (client, connection) = config.connect(NoTls).await.map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    // As the engine's own connections do: a server built with JIT compiles the engine's catalog
    // queries for seconds each, on every statement of every case. The oracle checks types, not plans.
    let _ = client.batch_execute("set jit = off").await;
    Ok(client)
}

/// The server `url` names, refused on port 5432, the shared server's: the oracle creates and drops databases, and runs only on a throwaway cluster.
fn throwaway_config(url: &str) -> Result<Config, String> {
    let config = Config::from_str(url).map_err(|e| e.to_string())?;
    if config.get_ports().contains(&5432) {
        return Err("port 5432 is the shared server; the oracle runs only on a throwaway cluster".into());
    }
    Ok(config)
}

pub(crate) async fn connect_admin(url: &str) -> Result<(Client, String, i32), String> {
    let client = connect(&throwaway_config(url)?).await?;
    let version: String = client.query_one("SHOW server_version_num", &[]).await.map_err(|e| e.to_string())?.get(0);
    Ok((client, url.to_string(), version.parse().unwrap_or(0)))
}

/// The name of the database a case runs in, on Postgres and MySQL, from the name of its directory.
pub(crate) fn case_database(case: &Path) -> String {
    let name: String = case.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    format!("reylo_oracle_{}", name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect::<String>())
}

/// The URL of another database of a URL's server, its settings as they are but one that names a database.
fn on_database(url: &str, db: &str) -> String {
    let (server, settings) = url.split_once('?').unwrap_or((url, ""));
    let host = server.find("://").map_or(0, |at| at + 3);
    let end = server[host..].find('/').map_or(server.len(), |at| host + at);
    let settings: Vec<&str> = settings.split('&').filter(|setting| !setting.is_empty() && !setting.starts_with("dbname=")).collect();
    format!("{}/{db}{}{}", &server[..end], if settings.is_empty() { "" } else { "?" }, settings.join("&"))
}

/// A database of the case's own on the server, dropped first if a run left it, and built by its
/// `setup.sql`: its name and a session on it.
pub(crate) async fn postgres_case(case: &Path, admin: &Client, admin_url: &str) -> Result<(String, Client), String> {
    let db = case_database(case);
    // Two messages: in one, CREATE DATABASE would run inside the batch's implicit transaction.
    admin.batch_execute(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)")).await.map_err(|e| format!("drop {db}: {}", pg_message(&e)))?;
    admin.batch_execute(&format!("CREATE DATABASE {db}")).await.map_err(|e| format!("create {db}: {}", pg_message(&e)))?;
    let client = connect(&throwaway_config(&on_database(admin_url, &db))?).await?;
    let setup = fs::read_to_string(case.join("setup.sql")).map_err(|e| e.to_string())?;
    client.batch_execute(&setup).await.map_err(|e| format!("setup.sql: {}", pg_message(&e)))?;
    Ok((db, client))
}

async fn run_postgres(case: &Path, admin: &Client, admin_url: &str, on: &On, keep: bool, timeout_ms: u64, given: &Map<String, Value>, dumped: &mut Map<String, Value>) -> Result<(Vec<String>, Vec<String>), String> {
    let name: String = case.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let (db, client) = postgres_case(case, admin, admin_url).await?;
    let mut lines = Vec::new();
    let mut analyzed = Vec::new();
    for (file, sql) in on.statements(case) {
        let analysis = match given.get(&format!("{name}/{file}")) {
            Some(answer) => answer.clone(),
            None => analyze_postgres(&client, &sql).await.map_err(|e| format!("{file}: {e}"))?,
        };
        lines.push(format!("{file}: {}", line(&analysis)));
        dumped.insert(format!("{name}/{file}"), analysis.clone());
        analyzed.push((file, sql, analysis));
    }
    same_under_other_settings(&client, &name, &analyzed, given).await?;
    planned_reads(&client, admin_url, &db, &name, &mut analyzed, given).await?;
    dumped.extend(analyzed.iter().map(|(file, _, analysis)| (format!("{name}/{file}"), analysis.clone())));
    // A value that contradicts a type is a failure whatever expected.txt says.
    let report = seed::check(&client, &analyzed, timeout_ms).await;
    drop(client);
    if !keep {
        let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)")).await;
    }
    let unchecked = seeded(case, lines.len(), report.map_err(|e| format!("seeding: {e}"))?)?;
    Ok((lines, unchecked))
}

/// What a Postgres session sets that may change how the server prints a value or an expression,
/// and that no statement's meaning turns on, each with another of its values.
const OTHER_SETTINGS: [(&str, &str); 5] = [("DateStyle", "Postgres, DMY"), ("IntervalStyle", "postgres_verbose"), ("TimeZone", "Asia/Kolkata"), ("extra_float_digits", "0"), ("bytea_output", "escape")];

/// Each statement analyzed again under other session settings, which must change nothing: a
/// descriptor is written in canonical text, never the session's. `search_path` gains a schema that
/// does not exist, which leaves what every name resolves to as it was. Each setting goes back to
/// what the case's own setup left it at.
pub(crate) async fn same_under_other_settings(client: &Client, case: &str, analyzed: &[(String, String, Value)], given: &Map<String, Value>) -> Result<(), String> {
    let setting = |name: &str, value: &str| format!("SELECT set_config('{name}', '{}', false)", value.replace('\'', "''"));
    let mut before = Vec::new();
    for (name, value) in OTHER_SETTINGS.iter().copied().chain([("search_path", "")]) {
        let current: String = client.query_one(&format!("SELECT current_setting('{name}')"), &[]).await.map_err(|e| pg_message(&e))?.get(0);
        let other = if name == "search_path" { format!("{current}, reylo_oracle_absent") } else { value.to_string() };
        client.batch_execute(&setting(name, &other)).await.map_err(|e| format!("{name}: {}", pg_message(&e)))?;
        before.push((name, current));
    }
    let mut outcome = Ok(());
    for (file, sql, analysis) in analyzed.iter().filter(|(file, _, _)| !given.contains_key(&format!("{case}/{file}"))) {
        match analyze_postgres(client, sql).await {
            Ok(again) if again == *analysis => {}
            Ok(again) => {
                outcome = Err(format!("{file}: another session's settings change its analysis: {} became {}", line(analysis), line(&again)));
                break;
            }
            Err(e) => {
                outcome = Err(format!("{file}: under another session's settings: {e}"));
                break;
            }
        }
    }
    for (name, value) in before {
        client.batch_execute(&setting(name, &value)).await.map_err(|e| format!("{name}: {}", pg_message(&e)))?;
    }
    outcome
}

pub(crate) async fn analyze_postgres(client: &Client, sql: &str) -> Result<Value, String> {
    let analysis = reylo_engine::clients::tokio_postgres::analyze(client, sql, &mut AnswerCache::default()).await.map_err(|e| e.to_string())?;
    wire(&analysis)
}

/// Each statement's reads of its tables, as its plan says them (`capabilities.reads`), beside its
/// analysis, planned on a session of their own, as `reylo analyze` plans them, but for those
/// `--analyses` gave, which hold the reads they are to be checked by.
async fn planned_reads(client: &Client, admin_url: &str, db: &str, case: &str, analyzed: &mut [(String, String, Value)], given: &Map<String, Value>) -> Result<(), String> {
    let mut session = reylo_engine::postgres::Session::open(&on_database(admin_url, db)).await.map_err(|e| e.to_string())?;
    // A plan writes a moment as its session reads it, which the case's setup may have set.
    let zone: String = client.query_one("select current_setting('TimeZone')", &[]).await.map_err(|e| pg_message(&e))?.get(0);
    session.query(&format!("set timezone = '{}'", zone.replace('\'', "''"))).await.map_err(|e| e.to_string())?;
    for (_, sql, analysis) in analyzed.iter_mut().filter(|(file, _, analysis)| !given.contains_key(&format!("{case}/{file}")) && analysis["capabilities"]["tables"].is_object()) {
        let Ok(read) = session.analyze(sql).await else { continue };
        let Ok(planned) = session.scans(sql, &read).await else { continue };
        if let Some(reads) = planned.reads.filter(|_| reylo_engine::scans::reads_all(&read)) {
            analysis["reads"] = serde_json::to_value(reads).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn pg_message(e: &tokio_postgres::Error) -> String {
    e.as_db_error().map(|d| format!("{} ({})", d.message(), d.code().code())).unwrap_or_else(|| e.to_string())
}

// ---------------------------------------------------------------------------------------------
// SQLite
// ---------------------------------------------------------------------------------------------

/// A fresh SQLite file for the case, built by its `setup.sql`: its path and a connection to it.
pub(crate) fn sqlite_case(case: &Path) -> Result<(PathBuf, rusqlite::Connection), String> {
    let setup = fs::read_to_string(case.join("setup.sql")).map_err(|e| e.to_string())?;
    sqlite_file(case, &setup, "")
}

/// A fresh SQLite file for the case, built by `setup`, its name ending in `suffix`: its path and a
/// connection to it.
fn sqlite_file(case: &Path, setup: &str, suffix: &str) -> Result<(PathBuf, rusqlite::Connection), String> {
    let name: String = case.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let file = std::env::temp_dir().join(format!("reylo-oracle-{name}{suffix}.db"));
    let _ = fs::remove_file(&file);
    // A libSQL case's schema is made on libSQL, whose file the engine reads as the engine's program
    // reads one, with rusqlite's SQLite, and its statements run on libSQL (`check_sqlite_case`).
    // Each connection is closed before the next is opened: two SQLite libraries in one process do
    // not see each other's locks on a file.
    if case.join("libsql").exists() {
        let lib = libsql::Connection::open(&file).map_err(|e| e.to_string())?;
        seed::SqliteDb::run_batch(&lib, setup).map_err(|e| format!("setup.sql on libSQL {}: {e}", libsql::version()))?;
        drop(lib);
        let db = rusqlite::Connection::open(&file).map_err(|e| e.to_string())?;
        return Ok((file, db));
    }
    let db = rusqlite::Connection::open(&file).map_err(|e| e.to_string())?;
    db.execute_batch(setup).map_err(|e| format!("setup.sql: {e}"))?;
    Ok((file, db))
}

fn run_sqlite(case: &Path, timeout_ms: u64, given: &Map<String, Value>, dumped: &mut Map<String, Value>) -> Result<(Vec<String>, Vec<String>), String> {
    let name: String = case.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let (file, db) = sqlite_case(case)?;
    let mut lines = Vec::new();
    let mut analyzed = Vec::new();
    for (file_name, sql) in statements(case) {
        let analysis = match given.get(&format!("{name}/{file_name}")) {
            Some(answer) => answer.clone(),
            None => analyze_sqlite(&db, &sql).map_err(|e| format!("{file_name}: {e}"))?,
        };
        lines.push(format!("{file_name}: {}", line(&analysis)));
        dumped.insert(format!("{name}/{file_name}"), analysis.clone());
        analyzed.push((file_name, sql, analysis));
    }
    // A value that contradicts a type is a failure whatever expected.txt says.
    let report = check_sqlite_case(case, &file, db, &analyzed, timeout_ms);
    let _ = fs::remove_file(&file);
    let unchecked = seeded(case, lines.len(), report.map_err(|e| format!("seeding: {e}"))?)?;
    Ok((lines, unchecked))
}

/// A generated case on Postgres: as [`run_postgres`], but a statement the database refuses, or the
/// engine cannot analyze, is set aside rather than failing the case ([`generate::Checked`]).
pub(crate) async fn generated_postgres(case: &Path, admin: &Client, admin_url: &str, statements: &[(String, String)], timeout_ms: u64) -> Result<generate::Checked, String> {
    // A setup the server refused leaves its database, which no later case's name reuses.
    let (db, client) = match postgres_case(case, admin, admin_url).await {
        Ok(built) => built,
        Err(e) => {
            let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", case_database(case))).await;
            return Err(e);
        }
    };
    let outcome = async {
        let mut checked = generate::Checked::default();
        for (file, sql) in statements {
            checked.add(file, sql, analyze_postgres(&client, sql).await);
        }
        if let Err(e) = same_under_other_settings(&client, "", &checked.analyzed, &Map::new()).await {
            checked.problems.push(e);
        }
        planned_reads(&client, admin_url, &db, "", &mut checked.analyzed, &Map::new()).await?;
        // A seeding that stopped keeps what the case found before it, and fails the case.
        match seed::check(&client, &checked.analyzed, timeout_ms).await {
            Ok(report) => checked.absorb(report),
            Err(e) => checked.problems.push(format!("seeding: {e}")),
        }
        Ok::<_, String>(checked)
    }
    .await;
    drop(client);
    let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)")).await;
    outcome
}

/// A generated case on SQLite, or libSQL: as [`run_sqlite`], with what [`generated_postgres`] sets aside.
pub(crate) fn generated_sqlite(case: &Path, statements: &[(String, String)], timeout_ms: u64) -> Result<generate::Checked, String> {
    let (file, mut db) = sqlite_case(case)?;
    let mut checked = generate::Checked::default();
    let mut uncoded: Vec<(&String, String)> = Vec::new();
    for (name, sql) in statements {
        if let Some(why) = error_flattened_away(&db, sql) {
            checked.refused.push((name.clone(), format!("{why} (as SQLite {} says with its query flattener off, and misses with it on)", rusqlite::version())));
            continue;
        }
        let analysis = analyze_sqlite(&db, sql);
        // SQLite's errors carry no code of the server's: one the analysis reports is SQLite's
        // refusal where the engine the statements run on does not prepare it either, and else
        // the engine's own.
        if let Some(why) = analysis.as_ref().ok().and_then(generate::uncoded_error) {
            uncoded.push((name, why));
            continue;
        }
        checked.add(name, sql, analysis);
    }
    if !uncoded.is_empty() {
        let on_libsql = case.join("libsql").exists();
        let sql_of = |name: &String| statements.iter().find(|(n, _)| n == name).map(|(_, s)| s.as_str()).unwrap_or("");
        // libSQL prepares the calls of its own functions, which rusqlite's SQLite does not know.
        // Each connection is closed before the next is opened, as [`sqlite_case`] says.
        let prepared: Vec<bool> = if on_libsql {
            drop(db);
            let lib = libsql::Connection::open(&file).map_err(|e| e.to_string())?;
            let prepared = uncoded.iter().map(|(name, _)| seed::SqliteDb::column_names(&lib, sql_of(name)).is_some()).collect();
            drop(lib);
            db = rusqlite::Connection::open(&file).map_err(|e| e.to_string())?;
            prepared
        } else {
            uncoded.iter().map(|(name, _)| db.prepare(sql_of(name)).is_ok()).collect()
        };
        let engine = if on_libsql { "libSQL" } else { "SQLite" };
        for ((name, why), prepared) in uncoded.into_iter().zip(prepared) {
            if prepared && on_libsql && sqlites_refusal(&db, sql_of(name), &why) {
                checked.refused.push((name.clone(), format!("{why} (as SQLite {} says, and libSQL {} does not)", rusqlite::version(), libsql::version())));
            } else if prepared {
                checked.problems.push(format!("{name}: the engine refuses a statement {engine} prepares: {why}"));
            } else {
                checked.refused.push((name.clone(), why));
            }
        }
    }
    let report = check_sqlite_case(case, &file, db, &checked.analyzed, timeout_ms);
    let _ = fs::remove_file(&file);
    match report {
        Ok(report) => checked.absorb(report),
        Err(e) => checked.problems.push(format!("seeding: {e}")),
    }
    Ok(checked)
}

/// Whether `why`, the engine's refusal of a statement libSQL prepares, is that of the SQLite the
/// engine reads statements with, which is newer than libSQL's and refuses some statements the older
/// one prepares: a table function in a FULL JOIN whose argument reads a table to its right, in the
/// select list of an EXISTS, which nothing reads. A name SQLite does not know, or a call with
/// arguments it does not take, may be libSQL's own, which the engine is to read, so refusing one is
/// the engine's failure.
fn sqlites_refusal(sqlite: &rusqlite::Connection, sql: &str, why: &str) -> bool {
    !["no such ", "wrong number of arguments to function "].iter().any(|unknown| why.starts_with(unknown)) && sqlite.prepare(sql).is_err_and(|e| e.to_string().starts_with(why))
}

/// The error of a statement SQLite prepares only because it merged its subqueries first. An
/// aggregate inside another of the same query, as in `max((SELECT total(o.x) …))` where both are
/// `o`'s, is an error SQLite looks for late, by how many queries apart the two stand. Its query
/// flattener lowers that count for each subquery it merges, so after two of them `total` passes for
/// the inner query's own, and the statement runs with a value that means nothing. The engine may
/// count one fewer, since it reads a VALUES of several rows as its rows, where SQLite adds a
/// subquery: the statement is set aside whether the engine takes it or refuses it.
fn error_flattened_away(sqlite: &rusqlite::Connection, sql: &str) -> Option<String> {
    /// SQLite's own name for the bit, in no header.
    const QUERY_FLATTENER: std::ffi::c_uint = 1;
    let disable = |optimizations: std::ffi::c_uint| unsafe { rusqlite::ffi::sqlite3_test_control(rusqlite::ffi::SQLITE_TESTCTRL_OPTIMIZATIONS, sqlite.handle(), optimizations) };
    sqlite.prepare(sql).ok()?;
    disable(QUERY_FLATTENER);
    let refused = sqlite.prepare(sql).err();
    disable(0);
    refused.map(|e| match e {
        rusqlite::Error::SqlInputError { msg, .. } => msg,
        e => e.to_string(),
    })
}

/// The first row of each query on a database built by the case's `setup.sql` alone, each value
/// as text (`NULL` for NULL): what a generated statement read where it failed.
pub(crate) async fn first_rows_postgres(case: &Path, admin: &Client, admin_url: &str, queries: &[String]) -> Result<Vec<Result<Option<Vec<String>>, String>>, String> {
    let (db, client) = postgres_case(case, admin, admin_url).await?;
    let mut out = Vec::with_capacity(queries.len());
    for q in queries {
        out.push(match client.simple_query(q).await {
            Ok(messages) => Ok(messages.iter().find_map(|m| match m {
                tokio_postgres::SimpleQueryMessage::Row(r) => Some((0..r.len()).map(|i| r.get(i).unwrap_or("NULL").to_string()).collect()),
                _ => None,
            })),
            Err(e) => Err(pg_message(&e)),
        });
    }
    drop(client);
    let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)")).await;
    Ok(out)
}

/// As [`first_rows_postgres`], on SQLite, or on libSQL for a libSQL case.
pub(crate) fn first_rows_sqlite(case: &Path, queries: &[String]) -> Result<Vec<Result<Option<Vec<String>>, String>>, String> {
    use rusqlite::types::Value as V;
    let (file, db) = sqlite_case(case)?;
    let text = |v: &V| match v {
        V::Null => "NULL".to_string(),
        V::Integer(n) => n.to_string(),
        V::Real(f) => format!("{f:?}"),
        V::Text(t) => format!("'{}'", t.replace('\'', "''")),
        V::Blob(b) => format!("X'{}'", b.iter().map(|x| format!("{x:02X}")).collect::<String>()),
    };
    let first = |conn: &dyn seed::SqliteDb| -> Vec<Result<Option<Vec<String>>, String>> {
        queries
            .iter()
            .map(|q| {
                let mut row: Option<Vec<String>> = None;
                conn.each_row(q, &[], &mut |r| {
                    if row.is_none() {
                        row = Some(r.iter().map(text).collect());
                    }
                })
                .map_err(|e| e.to_string())?;
                Ok(row)
            })
            .collect()
    };
    // Each connection is closed before the next is opened, as the case's own runs do.
    let out = if case.join("libsql").exists() {
        drop(db);
        let lib = libsql::Connection::open(&file).map_err(|e| e.to_string())?;
        first(&lib)
    } else {
        first(&db)
    };
    let _ = fs::remove_file(&file);
    Ok(out)
}

/// The case's statements run over its seeded states, on libSQL for a libSQL case, with the
/// engine's connection to the file closed first.
///
/// A problem a reference run over the same rows doesn't show is a note, not a failure: where the
/// reference runs the statement whole, or as far as the row that shows the problem, and holds to
/// the analysis, the difference is the database's own ([`upheld_by`]). libSQL is built on an older
/// SQLite than the one the engine reads statements with, and answers some statements otherwise:
/// where it contradicts the analysis, SQLite runs the case on the same file too ([`libsql_own`]).
/// And a known bug of the release that ran the case is checked by the case's schema without the
/// bug's trigger ([`KNOWN_BUGS`]).
pub(crate) fn check_sqlite_case(case: &Path, file: &Path, db: rusqlite::Connection, analyzed: &[(String, String, Value)], timeout_ms: u64) -> Result<seed::Report, String> {
    let report = if case.join("libsql").exists() {
        drop(db);
        let lib = libsql::Connection::open(file).map_err(|e| e.to_string())?;
        let report = seed::check_sqlite(&lib, analyzed, timeout_ms, &[])?;
        drop(lib);
        if report.problems.is_empty() {
            report
        } else {
            match rusqlite::Connection::open(file).map_err(|e| e.to_string()).and_then(|db| seed::check_sqlite(&db, analyzed, timeout_ms * REFERENCE_TIME, &report.shown)) {
                Ok(sqlite) => libsql_own(report, &sqlite, rusqlite::version()),
                Err(_) => report,
            }
        }
    } else {
        seed::check_sqlite(&db, analyzed, timeout_ms, &[])?
    };
    Ok(known_bugs(case, report, analyzed, timeout_ms))
}

/// How many times the timeout of the run it is compared with a reference run has: a statement that
/// doesn't end in it must get as far again, on a machine that may be busier.
const REFERENCE_TIME: u64 = 2;

/// libSQL's report of a case, each problem that SQLite `version`, on the same rows, upholds the
/// analysis against made a note ([`upheld_by`]).
fn libsql_own(libsql: seed::Report, sqlite: &seed::Report, version: &str) -> seed::Report {
    upheld_by(libsql, sqlite, &format!("libSQL's own answer, which SQLite {version} does not give on the same rows"))
}

/// `report`, each problem `reference` upholds the analysis against made a note saying `why`: the
/// reference found no problem with the statement, and either ran it whole, so that it answers
/// every value tried, with rows the analysis holds of or an error of its own, or returned the very
/// rows that show the problem in the same places, each value of its type, however long the
/// statement goes on after them ([`seed::Report::answered`]). So the difference is the run's
/// database's. Any other problem stays one, since nothing shows the analysis holds there.
fn upheld_by(mut report: seed::Report, reference: &seed::Report, why: &str) -> seed::Report {
    fn statement(problem: &str) -> Option<&str> {
        problem.split_once(": ").map(|(statement, _)| statement)
    }
    let upheld = |problem: &String| {
        let Some(file) = statement(problem) else { return false };
        let answered = reference.ran_whole.iter().any(|f| f == file) || reference.answered.contains(problem);
        answered && !reference.problems.iter().any(|p| statement(p) == Some(file))
    };
    let (own, kept): (Vec<String>, Vec<String>) = std::mem::take(&mut report.problems).into_iter().partition(upheld);
    report.problems = kept;
    report.notes.extend(own.into_iter().map(|p| format!("{p}: {why}")));
    report
}

/// A bug of a database engine's own releases that the generator's statements reach: what it does,
/// its fix upstream, the newest release known to have it, the problems it shows, and a change to a
/// schema that takes away its trigger and keeps every value and type the statements read.
struct KnownBug {
    what: &'static str,
    fix: &'static str,
    through: &'static str,
    /// Whether a problem is of the kind the bug shows: only such a problem can be the bug's.
    shows: fn(&str) -> bool,
    /// What the change does, for the note.
    changed: &'static str,
    /// The schema without the trigger; None where it has none.
    without: fn(&str) -> Option<String>,
}

/// The known bugs, kept here alone. A problem is the bug's where the case's statements, run again
/// over the same rows on the schema without its trigger, hold to the analysis ([`upheld_by`]). That
/// counts only on a release up to `through`, the SQLite release libSQL reports for libSQL, so a
/// newer one counts the problem again: a release with the fix shows none, and one that still has
/// the bug fails until its entry moves on.
const KNOWN_BUGS: &[KnownBug] = &[KnownBug {
    what: "a STRICT table's VIRTUAL generated REAL column comes back as an INTEGER where a sorter or an ephemeral table holds it",
    fix: "https://sqlite.org/src/info/bfff7ff37ae6e01c",
    through: "3.54.1",
    shows: |problem| problem.contains(" typed real holds the INTEGER "),
    changed: "its STRICT tables' VIRTUAL generated REAL columns STORED",
    without: real_virtual_stored,
}];

/// `report`, each problem a known bug of the release that ran the case explains made a note.
fn known_bugs(case: &Path, mut report: seed::Report, analyzed: &[(String, String, Value)], timeout_ms: u64) -> seed::Report {
    if report.problems.is_empty() {
        return report;
    }
    let on_libsql = case.join("libsql").exists();
    let (engine, version) = if on_libsql { ("libSQL", libsql::version()) } else { ("SQLite", rusqlite::version().to_string()) };
    let Ok(setup) = fs::read_to_string(case.join("setup.sql")) else { return report };
    let bugs: Vec<&KnownBug> = KNOWN_BUGS.iter().filter(|bug| at_most(&version, bug.through) && report.problems.iter().any(|p| (bug.shows)(p))).collect();
    for bug in bugs {
        let Some(without) = (bug.without)(&setup) else { continue };
        let Ok(reference) = sqlite_reference(case, &without, on_libsql, analyzed, timeout_ms, &report.shown) else { continue };
        report = the_bugs(bug, report, &reference, &format!("{engine} {version}'s known bug, which the same rows with {} don't show: {} ({})", bug.changed, bug.what, bug.fix));
    }
    report
}

/// `report`, each problem of the kind `bug` shows made a note where `reference` upholds its
/// statement ([`upheld_by`]); a problem of another kind stays one, whatever the reference shows.
fn the_bugs(bug: &KnownBug, mut report: seed::Report, reference: &seed::Report, why: &str) -> seed::Report {
    let (shown, others): (Vec<String>, Vec<String>) = std::mem::take(&mut report.problems).into_iter().partition(|p| (bug.shows)(p));
    report.problems = shown;
    let mut report = upheld_by(report, reference, why);
    report.problems.extend(others);
    report.problems.sort();
    report
}

/// The case's statements over their seeded states on a schema of its own, `setup`, on the library
/// that runs the case, against the rows it returned that show a problem.
fn sqlite_reference(case: &Path, setup: &str, on_libsql: bool, analyzed: &[(String, String, Value)], timeout_ms: u64, shown: &[seed::Shown]) -> Result<seed::Report, String> {
    let (file, db) = sqlite_file(case, setup, "-reference")?;
    let timeout_ms = timeout_ms * REFERENCE_TIME;
    let report = if on_libsql {
        drop(db);
        libsql::Connection::open(&file).map_err(|e| e.to_string()).and_then(|lib| seed::check_sqlite(&lib, analyzed, timeout_ms, shown))
    } else {
        seed::check_sqlite(&db, analyzed, timeout_ms, shown)
    };
    let _ = fs::remove_file(&file);
    report
}

/// Whether a dotted release is the same as `through` or older.
fn at_most(version: &str, through: &str) -> bool {
    let parts = |v: &str| v.split('.').map(|p| p.trim().parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parts(version) <= parts(through)
}

/// A schema with each VIRTUAL generated REAL column of a STRICT table STORED, which holds the same
/// REAL: a REAL carries no subtype, where a VIRTUAL TEXT column keeps its expression's JSON
/// subtype that a STORED one loses. Read from the text of each `CREATE TABLE`, by its tokens.
/// None where the schema has no such column.
fn real_virtual_stored(setup: &str) -> Option<String> {
    let tokens = sql_tokens(setup);
    let text = |k: usize| &setup[tokens[k].0..tokens[k].1];
    let is = |k: usize, word: &str| tokens[k].2 && text(k).eq_ignore_ascii_case(word);
    let mut stored = Vec::new();
    let mut at = 0;
    while at < tokens.len() {
        let end = (at..tokens.len()).find(|&k| text(k) == ";").unwrap_or(tokens.len());
        let created = is(at, "create") && (at..end.min(at + 4)).any(|k| is(k, "table")) && !(at..end.min(at + 4)).any(|k| is(k, "virtual"));
        // The column list, between the first parenthesis and the one that closes it.
        let open = (at..end).find(|&k| text(k) == "(");
        let close = open.and_then(|open| {
            let mut depth = 0i32;
            (open..end).find(|&k| {
                depth += match text(k) { "(" => 1, ")" => -1, _ => 0 };
                depth == 0
            })
        });
        if let (true, Some(open), Some(close)) = (created, open, close) {
            if (close + 1..end).any(|k| is(k, "strict")) {
                let (mut depth, mut from) = (0i32, open + 1);
                for k in open + 1..=close {
                    let part_ends = k == close || (depth == 0 && text(k) == ",");
                    if part_ends {
                        // A column `name REAL … AS (…) VIRTUAL`.
                        if from + 1 < k && is(from + 1, "real") {
                            if let Some(v) = (from..k).rev().find(|&j| is(j, "virtual")).filter(|&v| v > from && text(v - 1) == ")") {
                                stored.push(v);
                            }
                        }
                        from = k + 1;
                    }
                    depth += match text(k) { "(" => 1, ")" => -1, _ => 0 };
                }
            }
        }
        at = end + 1;
    }
    if stored.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(setup.len());
    let mut last = 0;
    for k in stored {
        out.push_str(&setup[last..tokens[k].0]);
        out.push_str("STORED");
        last = tokens[k].1;
    }
    Some(out + &setup[last..])
}

/// SQLite's tokens of a text, each its start, its end and whether it is a word (a keyword or a bare
/// name), with whitespace and comments left out and a quoted name or a string one token.
fn sql_tokens(sql: &str) -> Vec<(usize, usize, bool)> {
    let b = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'-' && b.get(i + 1) == Some(&b'-') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                i += 1;
            }
            i = (i + 2).min(b.len());
        } else {
            let start = i;
            let word = c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
            match c {
                b'\'' | b'"' | b'`' => {
                    i += 1;
                    while i < b.len() && !(b[i] == c && b.get(i + 1) != Some(&c)) {
                        i += if b[i] == c { 2 } else { 1 };
                    }
                    i = (i + 1).min(b.len());
                }
                b'[' => {
                    while i < b.len() && b[i] != b']' {
                        i += 1;
                    }
                    i = (i + 1).min(b.len());
                }
                _ if word => {
                    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$' || b[i] >= 0x80) {
                        i += 1;
                    }
                }
                _ => i += 1,
            }
            out.push((start, i, word));
        }
    }
    out
}

pub(crate) fn analyze_sqlite(db: &rusqlite::Connection, sql: &str) -> Result<Value, String> {
    let analysis = reylo_engine::clients::rusqlite::analyze(db, sql, &mut AnswerCache::default()).map_err(|e| e.to_string())?;
    wire(&analysis)
}

// ---------------------------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------------------------

/// One entry of a `--mutate` file: a statement of a case, a JSON pointer into the engine's fresh
/// analysis of it, the value put there, and a text that a problem the oracle reports must hold.
pub(crate) struct Mutation {
    pub(crate) case: String,
    pub(crate) file: String,
    pointer: String,
    value: Value,
    problem: String,
}

impl Mutation {
    /// The entries of a `--mutate` file.
    fn read(path: &Path) -> Result<Vec<Mutation>, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("--mutate {}: {e}", path.display()))?;
        let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(&text) else { return Err(format!("--mutate {}: not a JSON array of mutations", path.display())) };
        entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let field = |key: &str| entry[key].as_str().map(String::from).ok_or_else(|| format!("--mutate {}: mutation {} has no {key}", path.display(), i + 1));
                let statement = field("statement")?;
                let Some((case, file)) = statement.split_once('/') else { return Err(format!("--mutate {}: mutation {} names no <case>/<file>", path.display(), i + 1)) };
                let value = entry.get("value").cloned().ok_or_else(|| format!("--mutate {}: mutation {} has no value", path.display(), i + 1))?;
                Ok(Mutation { case: case.into(), file: file.into(), pointer: field("pointer")?, value, problem: field("problem")? })
            })
            .collect()
    }

    /// The name the changed statement runs under, the `n`-th of the file, which every problem it
    /// raises starts with.
    pub(crate) fn label(&self, n: usize) -> String {
        format!("{} [mutation {n}]", self.file)
    }

    /// The analysis with the value at the pointer: in place of what is there, or as a new key of
    /// the object that holds it.
    pub(crate) fn apply(&self, mut analysis: Value) -> Result<Value, String> {
        if let Some(at) = analysis.pointer_mut(&self.pointer) {
            *at = self.value.clone();
            return Ok(analysis);
        }
        let (parent, key) = self.pointer.rsplit_once('/').ok_or_else(|| format!("{}: {} is no JSON pointer", self.file, self.pointer))?;
        match analysis.pointer_mut(parent) {
            Some(Value::Object(object)) => {
                object.insert(key.replace("~1", "/").replace("~0", "~"), self.value.clone());
                Ok(analysis)
            }
            _ => Err(format!("{}: {} names nothing in its analysis", self.file, self.pointer)),
        }
    }
}

/// Run each mutation of `file` whose case is among `cases`, and report whether the oracle reported
/// its problem.
async fn mutations(file: &Path, cases: &[PathBuf], url: Option<&str>, mysql_url: Option<&str>, clickhouse_url: Option<&str>, sqlserver_url: Option<&str>, timeout_ms: u64) -> ExitCode {
    let entries = match Mutation::read(file) {
        Ok(entries) => entries,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    // A case no named directory is may be another shard's, but it is one of the file's own cases.
    let root = file.parent().unwrap_or(Path::new(".")).join("cases");
    for (i, m) in entries.iter().enumerate() {
        if !root.join(&m.case).join(&m.file).is_file() {
            eprintln!("--mutate {}: mutation {} names {}/{}, which {} does not hold", file.display(), i + 1, m.case, m.file, root.display());
            return ExitCode::from(2);
        }
    }
    let (mut caught, mut missed) = (0, 0);
    let mut admin: Option<(Client, String, i32)> = None;
    let mut mysql_server: Option<mysql::Server> = None;
    let mut sqlserver_server: Option<sqlserver::Server> = None;
    let mut clickhouse_server: Option<clickhouse::Server> = None;
    for case in cases {
        let name = case.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mine: Vec<(usize, &Mutation)> = entries.iter().enumerate().filter(|(_, m)| m.case == name).map(|(i, m)| (i + 1, m)).collect();
        if mine.is_empty() {
            continue;
        }
        let dialect = fs::read_to_string(case.join("dialect")).map(|s| s.trim().to_string()).unwrap_or_else(|_| "postgres".into());
        let timeout_ms = fs::read_to_string(case.join("timeout")).ok().and_then(|s| s.trim().parse::<u64>().ok()).filter(|ms| *ms > 0).unwrap_or(timeout_ms);
        let report = if dialect == "sqlite" {
            mutate_sqlite(case, &mine, timeout_ms)
        } else if dialect == "mysql" {
            if mysql_server.is_none() {
                let Some(url) = mysql_url else {
                    eprintln!("a MySQL case needs --mysql-url (or ORACLE_MYSQL_URL): a throwaway server, never a shared one");
                    return ExitCode::from(2);
                };
                match mysql::connect(url).await {
                    Ok(server) => mysql_server = Some(server),
                    Err(e) => {
                        eprintln!("cannot connect to {url}: {e}");
                        return ExitCode::from(2);
                    }
                }
            }
            mysql::mutate(case, mysql_server.as_mut().expect("connected above"), timeout_ms, &mine).await
        } else if dialect == "sqlserver" {
            if sqlserver_server.is_none() {
                let Some(url) = sqlserver_url else {
                    eprintln!("a SQL Server case needs --sqlserver-url (or ORACLE_SQLSERVER_URL): a throwaway server, never a shared one");
                    return ExitCode::from(2);
                };
                match sqlserver::connect(url).await {
                    Ok(server) => sqlserver_server = Some(server),
                    Err(e) => {
                        eprintln!("cannot connect to the SQL Server: {e}");
                        return ExitCode::from(2);
                    }
                }
            }
            sqlserver::mutate(case, sqlserver_server.as_mut().expect("connected above"), timeout_ms, &mine).await
        } else if dialect == "clickhouse" {
            if clickhouse_server.is_none() {
                let Some(url) = clickhouse_url else {
                    eprintln!("a ClickHouse case needs --clickhouse-url (or ORACLE_CLICKHOUSE_URL): a throwaway server, never a shared one");
                    return ExitCode::from(2);
                };
                match clickhouse::connect(url) {
                    Ok(server) => clickhouse_server = Some(server),
                    Err(e) => {
                        eprintln!("cannot connect to the ClickHouse server: {e}");
                        return ExitCode::from(2);
                    }
                }
            }
            clickhouse::mutate(case, clickhouse_server.as_mut().expect("connected above"), timeout_ms, &mine)
        } else {
            if admin.is_none() {
                let Some(url) = url else {
                    eprintln!("a Postgres case needs --url (or ORACLE_URL): a throwaway server, never a shared one");
                    return ExitCode::from(2);
                };
                match connect_admin(url).await {
                    Ok(a) => admin = Some(a),
                    Err(e) => {
                        eprintln!("cannot connect to {url}: {e}");
                        return ExitCode::from(2);
                    }
                }
            }
            let (client, config, _) = admin.as_ref().expect("connected above");
            mutate_postgres(case, client, config, timeout_ms, &mine).await
        };
        let report = match report {
            Ok(report) => report,
            Err(e) => {
                println!("{}: FAILED: {e}", case.display());
                missed += mine.len();
                continue;
            }
        };
        for (n, m) in &mine {
            let label = m.label(*n);
            let raised: Vec<&String> = report.problems.iter().filter(|p| p.starts_with(&format!("{label}: "))).collect();
            match raised.iter().find(|p| p.contains(&m.problem)) {
                Some(problem) => {
                    caught += 1;
                    println!("{}: mutation {n} ({} {}) caught: {problem}", case.display(), m.file, m.pointer);
                }
                None => {
                    missed += 1;
                    println!("{}: MISSED mutation {n} ({} {}): no problem says {:?}", case.display(), m.file, m.pointer, m.problem);
                    for (_, why) in report.unchecked.iter().filter(|(file, _)| *file == label) {
                        println!("    it never ran: {why}");
                    }
                    for problem in &raised {
                        println!("    {problem}");
                    }
                }
            }
        }
    }
    println!("{} mutation(s), {missed} missed", caught + missed);
    if missed > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// A Postgres case's mutations, checked over its seeded states as the case's statements are.
async fn mutate_postgres(case: &Path, admin: &Client, admin_url: &str, timeout_ms: u64, mutations: &[(usize, &Mutation)]) -> Result<seed::Report, String> {
    let (db, client) = postgres_case(case, admin, admin_url).await?;
    let mut analyzed = Vec::new();
    let outcome = async {
        for (n, m) in mutations {
            let sql = fs::read_to_string(case.join(&m.file)).map_err(|e| format!("{}: {e}", m.file))?;
            let analysis = analyze_postgres(&client, &sql).await.map_err(|e| format!("{}: {e}", m.file))?;
            analyzed.push((m.label(*n), sql, m.apply(analysis)?));
        }
        seed::check(&client, &analyzed, timeout_ms).await
    }
    .await;
    drop(client);
    let _ = admin.batch_execute(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)")).await;
    outcome
}

/// A SQLite case's mutations, checked over its seeded states as the case's statements are.
fn mutate_sqlite(case: &Path, mutations: &[(usize, &Mutation)], timeout_ms: u64) -> Result<seed::Report, String> {
    let (file, db) = sqlite_case(case)?;
    let outcome = (|| {
        let mut analyzed = Vec::new();
        for (n, m) in mutations {
            let sql = fs::read_to_string(case.join(&m.file)).map_err(|e| format!("{}: {e}", m.file))?;
            let analysis = analyze_sqlite(&db, &sql).map_err(|e| format!("{}: {e}", m.file))?;
            analyzed.push((m.label(*n), sql, m.apply(analysis)?));
        }
        Ok(analyzed)
    })();
    let outcome = outcome.and_then(|analyzed| check_sqlite_case(case, &file, db, &analyzed, timeout_ms));
    let _ = fs::remove_file(&file);
    outcome
}

// ---------------------------------------------------------------------------------------------
// The printed form
// ---------------------------------------------------------------------------------------------

/// `many (id: int4) -> { id: int4, title: text, author: text? } key (id) ordered`, ` value` where the
/// result is the one column's values, then any diagnostics: each type as [`Type::short`] prints it.
fn line(analysis: &Value) -> String {
    let field = |v: &Value| format!("{}: {}{}", v["name"].as_str().unwrap_or("?"), render(&v["type"]), if v["nullable"].as_bool().unwrap_or(false) { "?" } else { "" });
    let params: Vec<String> = analysis["params"].as_array().map(|a| a.iter().map(field).collect()).unwrap_or_default();
    let columns: Vec<String> = analysis["columns"].as_array().map(|a| a.iter().map(field).collect()).unwrap_or_default();
    let mut out = format!("{} ({}) -> {{ {} }}", analysis["cardinality"].as_str().unwrap_or("?"), params.join(", "), columns.join(", "));
    // The result keys, which a result of more than one row may have.
    if let Some(keys) = analysis["unique"].as_array().filter(|k| !k.is_empty()) {
        let shown: Vec<String> = keys.iter().map(|key| format!("({})", key.as_array().into_iter().flatten().map(|k| k.as_str().unwrap_or("?")).collect::<Vec<_>>().join(", "))).collect();
        out.push_str(&format!(" key {}", shown.join(", ")));
    }
    // The columns of the result its ORDER BY sorts on.
    if let Some(order) = analysis["order"].as_array().filter(|o| !o.is_empty()) {
        let shown: Vec<String> = order.iter().map(|o| format!("{}{} nulls {}", o["column"].as_str().unwrap_or("?"), if o["desc"].as_bool() == Some(true) { " desc" } else { "" }, o["nulls"].as_str().unwrap_or("?"))).collect();
        out.push_str(&format!(" sorted ({})", shown.join(", ")));
    }
    // An ORDER BY that orders the rows totally.
    if analysis["ordered"].as_bool() == Some(true) {
        out.push_str(" ordered");
    }
    if analysis["value"].as_bool() == Some(true) {
        out.push_str(" value");
    }
    for d in analysis["diagnostics"].as_array().into_iter().flatten() {
        out.push_str(&format!(" !! reylo{}: {}", d["code"], d["message"].as_str().unwrap_or("")));
    }
    out
}

/// The analysis as JSON, held to the round trip `reylo/.cache/` takes it through: what reads back
/// from it writes the same JSON.
pub(crate) fn wire(analysis: &reylo_engine_core::api::Analysis) -> Result<Value, String> {
    let value = serde_json::to_value(analysis).map_err(|e| e.to_string())?;
    let back: reylo_engine_core::api::Analysis = serde_json::from_value(value.clone()).map_err(|e| format!("the analysis doesn't read back from its JSON: {e}"))?;
    if serde_json::to_value(&back).map_err(|e| e.to_string())? != value {
        return Err("the analysis reads back from its JSON as another".into());
    }
    Ok(value)
}

/// A type in one short line ([`Type::short`]), then the comments its fields carry (`/* a.b: '…' */`),
/// or the JSON it is where it is no type the engine writes.
fn render(ty: &Value) -> String {
    match serde_json::from_value::<Type>(ty.clone()) {
        Ok(t) => {
            let mut notes = Vec::new();
            comments(&t, "", &mut notes);
            if notes.is_empty() { t.short() } else { format!("{} /* {} */", t.short(), notes.join(", ")) }
        }
        Err(_) => ty.to_string(),
    }
}

/// Each comment a field inside `ty` carries, at its path from the type (`author.name: 'Shown publicly'`).
fn comments(ty: &Type, path: &str, out: &mut Vec<String>) {
    use reylo_engine_core::types::Kind;
    let at = |name: &str| if path.is_empty() { name.to_string() } else { format!("{path}.{name}") };
    match &ty.kind {
        Kind::Struct(s) => {
            for f in &s.fields {
                if let Some(comment) = &f.comment {
                    out.push(format!("{}: '{}'", at(&f.name), comment.replace('\'', "''").replace('\n', "\\n")));
                }
                comments(&f.ty, &at(&f.name), out);
            }
        }
        Kind::Array(a) => comments(&a.element.ty, &at("[]"), out),
        Kind::Map(m) => comments(&m.value.ty, &at("*"), out),
        // A document's keys carry their columns' comments, and JSON a CHECK holds to a schema that schema's descriptions.
        Kind::JsonEncoded(document) => comments(&document.value.ty, path, out),
        Kind::Json(_) => schema_comments(&ty.schema().unwrap_or(Value::Bool(true)), path, out),
        Kind::Union(u) => u.members.iter().for_each(|m| comments(m, path, out)),
        _ => {}
    }
}

/// The comments a document's schema carries on its keys, each its `description`, at the key's place.
fn schema_comments(schema: &Value, path: &str, out: &mut Vec<String>) {
    let at = |name: &str| if path.is_empty() { name.to_string() } else { format!("{path}.{name}") };
    for (name, s) in schema["properties"].as_object().into_iter().flatten() {
        if let Some(comment) = s["description"].as_str() {
            out.push(format!("{}: '{}'", at(name), comment.replace('\'', "''").replace('\n', "\\n")));
        }
        schema_comments(s, &at(name), out);
    }
    // An array's items at `[]`, an object's values under any key at `*`.
    for (key, place) in [("items", "[]"), ("additionalProperties", "*")] {
        if schema[key].is_object() {
            schema_comments(&schema[key], &at(place), out);
        }
    }
    for s in schema["anyOf"].as_array().into_iter().flatten() {
        schema_comments(s, path, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_libsql_problem_is_libsql_s_own_only_where_sqlite_upholds_the_whole_statement() {
        let report = |problems: &[&str], ran_whole: &[&str]| seed::Report { problems: problems.iter().map(|p| p.to_string()).collect(), ran_whole: ran_whole.iter().map(|f| f.to_string()).collect(), ..seed::Report::default() };
        let libsql = report(&["one.sql: proven one, returned 0 rows with ()", "count.sql: proven one, returned 2 rows with ()", "slow.sql: column a holds 1.5, typed int64 with ()"], &[]);
        // SQLite ran one.sql whole and found nothing; it contradicts count.sql too, with another
        // count; and it did not run slow.sql whole, as where a run timed out.
        let sqlite = report(&["count.sql: proven one, returned 3 rows with ()"], &["one.sql", "count.sql"]);
        let out = libsql_own(libsql, &sqlite, "3.51.3");
        assert_eq!(out.problems, ["count.sql: proven one, returned 2 rows with ()", "slow.sql: column a holds 1.5, typed int64 with ()"]);
        assert_eq!(out.notes, ["one.sql: proven one, returned 0 rows with (): libSQL's own answer, which SQLite 3.51.3 does not give on the same rows"]);
    }

    #[test]
    fn a_statement_libsql_prepares_is_refused_only_where_sqlite_itself_refuses_it() {
        let case = std::env::temp_dir().join(format!("reylo-oracle-libsql-refusal-{}", std::process::id()));
        fs::create_dir_all(&case).unwrap();
        fs::write(case.join("setup.sql"), "CREATE TABLE t0 (c0 INTEGER, c1 TEXT NOT NULL PRIMARY KEY);").unwrap();
        fs::write(case.join("libsql"), "").unwrap();
        // The function's argument reads the table to its right, in a select list nothing reads.
        let statements = [("right.sql".to_string(), "SELECT EXISTS (SELECT (SELECT 'a' FROM json_tree(json_object('a', a3.c0)) AS a2 FULL JOIN t0 AS a3 ON a2.fullkey = a3.c1) FROM t0) AS x".to_string())];
        let checked = generated_sqlite(&case, &statements, 2000).unwrap();
        let _ = fs::remove_dir_all(&case);
        assert_eq!(checked.problems, Vec::<String>::new());
        assert_eq!(checked.refused.iter().map(|(file, _)| file.as_str()).collect::<Vec<_>>(), ["right.sql"]);
        assert!(checked.refused[0].1.starts_with("table-function argument references tables to its right (as SQLite "), "{}", checked.refused[0].1);

        let sqlite = rusqlite::Connection::open_in_memory().unwrap();
        // What libSQL adds stays the engine's to read, and so does a statement SQLite prepares.
        for (sql, why) in [("SELECT vector32('[1]')", "no such function: vector32"), ("SELECT hex(1, 2)", "wrong number of arguments to function hex()"), ("SELECT 1", "")] {
            assert!(!sqlites_refusal(&sqlite, sql, why), "{sql}");
        }
        // An error of the engine's own, on a statement SQLite refuses for another reason.
        assert!(!sqlites_refusal(&sqlite, "SELECT 1 LIMIT x", "the engine's own"));
    }

    #[test]
    fn a_statement_sqlite_prepares_only_by_merging_its_subqueries_is_refused() {
        let case = std::env::temp_dir().join(format!("reylo-oracle-flattened-{}", std::process::id()));
        fs::create_dir_all(&case).unwrap();
        fs::write(case.join("setup.sql"), "CREATE TABLE o (x INTEGER); INSERT INTO o VALUES (1), (2); CREATE TABLE t (y INTEGER); INSERT INTO t VALUES (1), (5);").unwrap();
        // `max` reads no column of `t`, so it is `o`'s, as the `total` inside it is.
        let nested = |from: &str| format!("SELECT (SELECT max((SELECT total(o.x) + count(*) FROM {from} AS v)) FROM t) AS a FROM o");
        let statements = [
            // The engine refuses it: a VALUES of several rows is one subquery more to SQLite alone.
            ("values.sql", nested("(SELECT column1 AS c FROM (VALUES (1), (2)))")),
            // The engine takes it, as SQLite does.
            ("tables.sql", nested("(SELECT c FROM (SELECT y AS c FROM t))")),
            // SQLite finds the error as it is.
            ("one.sql", nested("(SELECT y AS c FROM t)")),
            // `max` reads `t`, whose own it is.
            ("valid.sql", "SELECT (SELECT max(t.y + (SELECT total(o.x) + count(*) FROM (SELECT c FROM (SELECT y AS c FROM t)) AS v)) FROM t) AS a FROM o".to_string()),
        ]
        .map(|(file, sql)| (file.to_string(), sql));
        let checked = generated_sqlite(&case, &statements, 2000).unwrap();
        let _ = fs::remove_dir_all(&case);
        assert_eq!(checked.problems, Vec::<String>::new());
        let mut refused: Vec<&str> = checked.refused.iter().map(|(file, _)| file.as_str()).collect();
        refused.sort();
        assert_eq!(refused, ["one.sql", "tables.sql", "values.sql"]);
        assert!(checked.refused.iter().all(|(_, why)| why.starts_with("misuse of aggregate: total()")), "{:?}", checked.refused);
        assert_eq!(checked.analyzed.iter().map(|(file, ..)| file.as_str()).collect::<Vec<_>>(), ["valid.sql"]);
    }

    #[test]
    fn a_known_bug_counts_up_to_its_newest_release_and_takes_only_its_trigger_away() {
        assert!(at_most("3.54.1", "3.54.1") && at_most("3.45.1", "3.54.1") && at_most("3.9.0", "3.54.1"));
        assert!(!at_most("3.54.2", "3.54.1") && !at_most("3.55.0", "3.54.1") && !at_most("4.0", "3.54.1"));
        // Only a STRICT table's REAL columns: a TEXT one keeps its JSON subtype only while VIRTUAL,
        // and a table that isn't STRICT has no such bug.
        let setup = "CREATE TABLE t0 (c0 REAL, c1 REAL GENERATED ALWAYS AS (c0 + 1) virtual, j TEXT AS (json_object('a', c0)) VIRTUAL, \"c ) virtual\" REAL AS (round(c0, 1)) VIRTUAL, CHECK (c0 <> 0)) STRICT;\n-- a REAL AS (x) VIRTUAL in a comment\nCREATE TABLE t1 (c0 REAL, c1 REAL AS (c0) VIRTUAL);\nCREATE VIRTUAL TABLE f USING fts5(body);";
        assert_eq!(real_virtual_stored(setup).as_deref(), Some("CREATE TABLE t0 (c0 REAL, c1 REAL GENERATED ALWAYS AS (c0 + 1) STORED, j TEXT AS (json_object('a', c0)) VIRTUAL, \"c ) virtual\" REAL AS (round(c0, 1)) STORED, CHECK (c0 <> 0)) STRICT;\n-- a REAL AS (x) VIRTUAL in a comment\nCREATE TABLE t1 (c0 REAL, c1 REAL AS (c0) VIRTUAL);\nCREATE VIRTUAL TABLE f USING fts5(body);"));
        assert_eq!(real_virtual_stored("CREATE TABLE t (j TEXT AS ('{}') VIRTUAL) STRICT;"), None);
        // A problem of another kind stays one, whatever the reference run shows.
        let report = |problems: &[&str], ran_whole: &[&str]| seed::Report { problems: problems.iter().map(|p| p.to_string()).collect(), ran_whole: ran_whole.iter().map(|f| f.to_string()).collect(), ..seed::Report::default() };
        let found = report(&["a.sql: column c0 typed real holds the INTEGER 0 with ()", "a.sql: column j typed json holds a text, not an object, with ()"], &[]);
        let out = the_bugs(&KNOWN_BUGS[0], found, &report(&[], &["a.sql"]), "the bug");
        assert_eq!(out.problems, ["a.sql: column j typed json holds a text, not an object, with ()"]);
        assert_eq!(out.notes, ["a.sql: column c0 typed real holds the INTEGER 0 with (): the bug"]);
        // Where the reference didn't run the statement whole, it answers for the rows it returned
        // again alone, and for none where it finds a problem of its own.
        let slow = ["a.sql: column c0 typed real holds the INTEGER 0 with ()", "a.sql: column c0 typed real holds the INTEGER 1 with ()"];
        let answered = |problems: &[&str]| seed::Report { answered: vec![slow[0].to_string()], ..report(problems, &[]) };
        assert_eq!(the_bugs(&KNOWN_BUGS[0], report(&slow, &[]), &answered(&[]), "the bug").problems, slow[1..]);
        assert_eq!(the_bugs(&KNOWN_BUGS[0], report(&slow, &[]), &answered(&["a.sql: column c0 typed real holds the INTEGER 2 with ()"]), "the bug").problems, slow);
    }
    use serde_json::json;

    #[test]
    fn a_case_with_every_statement_skipped_holds_its_empty_expectations() {
        // Every statement of the case skipped on this server: no lines on either side.
        assert_eq!(text_of(&[]), "");
        assert!(holds("", &[]));
        let lines = ["a.sql: one () -> { x: int }".to_string()];
        assert!(holds("a.sql: one () -> { x: int }\n", &lines));
        assert!(holds("a.sql: one () -> { x: int }", &lines), "a last line with no newline holds the same");
        assert!(!holds("", &lines) && !holds("a.sql: one () -> { x: int }\n", &[]));
        let split = ["a.sql: one () -> { \"a\nb\": int }".to_string()];
        assert!(holds(&text_of(&split), &split), "a line holding a newline holds its own blessed text");
    }

    #[test]
    fn a_bless_leaves_the_files_of_other_series() {
        let case = std::env::temp_dir().join(format!("reylo-oracle-series-{}", std::process::id()));
        fs::create_dir_all(&case).unwrap();
        for name in ["expected.txt", "expected-14.txt", "expected-19.txt", "unchecked-19.txt"] {
            fs::write(case.join(name), "").unwrap();
        }
        let on = |series: &str| On { series: Some(series.to_string()), skipped: Vec::new() };
        assert_eq!(on("18").left(&case), ["expected-14.txt", "expected-19.txt"]);
        assert_eq!(on("19").left(&case), ["expected-14.txt"]);
        fs::remove_dir_all(&case).unwrap();
    }

    #[test]
    fn a_series_file_holds_only_the_statements_it_answers_otherwise() {
        let base = "a.sql: one () -> { x: int }\nb.sql: many () -> { y: text? }\n";
        // The series answers b.sql otherwise, and a.sql as expected.txt has it.
        assert_eq!(overlay(base, "b.sql: many () -> { y: text }\n"), "a.sql: one () -> { x: int }\nb.sql: many () -> { y: text }\n");
        // A line blessed into expected.txt holds on the series where it has no line of its own.
        assert_eq!(overlay("a.sql: one () -> { x: bigint }\nb.sql: many () -> { y: text? }\n", "b.sql: many () -> { y: text }\n"), "a.sql: one () -> { x: bigint }\nb.sql: many () -> { y: text }\n");
        assert_eq!(overlay("", "a.sql: one () -> { x: int }\n"), "a.sql: one () -> { x: int }\n");
        // A statement the series alone has a line for, as after a bless on that series, sits where a run puts it.
        assert_eq!(overlay("b.sql: many () -> { y: text? }\n", "a.sql: one () -> { x: int }\n"), "a.sql: one () -> { x: int }\nb.sql: many () -> { y: text? }\n");
        let actual = ["a.sql: one () -> { x: int }".to_string(), "b.sql: many () -> { y: text }".to_string()];
        assert_eq!(differing(base, &actual), "b.sql: many () -> { y: text }\n");
        assert_eq!(differing(base, &actual[..1]), "");
        assert_eq!(overlay(base, &differing(base, &actual)), actual.join("\n") + "\n");
    }

    #[test]
    fn min_version_names_only_statements() {
        let statements = ["a.sql".to_string(), "b.sql".to_string()];
        assert_eq!(parse_min_versions("160000\na.sql 180000\n", &statements), Ok((160000, vec![("a.sql".to_string(), 180000)])));
        // A file of the case that is no statement, a name without its extension, and a path to a statement all skip nothing.
        for line in ["setup.sql 180000", "expected.txt 180000", "a 180000", "./a.sql 180000"] {
            assert!(parse_min_versions(line, &statements).is_err(), "{line}");
        }
    }

    #[test]
    fn a_mutation_puts_its_value_at_its_pointer() {
        let m = |pointer: &str, value: Value| Mutation { case: "c".into(), file: "s.sql".into(), pointer: pointer.into(), value, problem: String::new() };
        let analysis = json!({"cardinality": "many", "columns": [{"name": "id", "nullable": true}]});
        assert_eq!(m("/cardinality", json!("one")).apply(analysis.clone()).unwrap()["cardinality"], "one");
        assert_eq!(m("/columns/0/nullable", json!(false)).apply(analysis.clone()).unwrap()["columns"][0]["nullable"], false);
        // A key the analysis leaves out goes into the object that would hold it.
        assert_eq!(m("/unique", json!([["id"]])).apply(analysis.clone()).unwrap()["unique"], json!([["id"]]));
        assert_eq!(m("/columns/0/a~1b", json!(1)).apply(analysis.clone()).unwrap()["columns"][0]["a/b"], 1);
        assert!(m("/columns/3/nullable", json!(false)).apply(analysis.clone()).is_err());
        assert!(m("/params/0", json!(1)).apply(analysis).is_err());
        assert_eq!(m("", json!(1)).label(3), "s.sql [mutation 3]");
    }
}
