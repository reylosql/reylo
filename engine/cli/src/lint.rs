//! `reylo lint`: each error in a project's statements, as `reylo analyze` reports it, and each
//! table they read every row of where an index could narrow the read, from the database's own plan
//! of each statement ([`reylo_engine::scans`]), with an exit of 1 when there is one, for CI; and
//! with `--watch`, again on each save.

use crate::analyze::{check, failed, reported, Session, Target};
use reylo_engine_core::types::DialectVersion;
use reylo_migrate::commands::{clock, paint};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const USAGE: &str = "Usage: reylo lint <file.sql | directory | 'glob' | -> ... [--watch] [--url <url>]

Checks each statement against the database. Prints each error as reylo analyze does, and each
filter or join that reads a whole table without an index, from the statement's EXPLAIN. Nothing
runs and no rows are needed, so a development database works.

Directories are searched for .sql files, quoted globs are expanded by Reylo, and - reads
one statement from standard input. Indexes are checked on Postgres, MySQL and SQLite; ClickHouse
and SQL Server are checked for errors alone.

Flags:
  --watch                   Check again each time a file is saved, added or removed
  --url <url>               Use this database instead of the project's

Exit codes:
  0  No errors, and an index can serve every checked filter and join
  1  At least one error, or one unindexed filter or join
  2  Cannot reach the database or read the input";

pub fn run(args: &[String]) -> i32 {
    let mut url: Option<String> = None;
    let mut watch = false;
    let mut paths: Vec<String> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return 0;
            }
            "--watch" => watch = true,
            "--url" => match rest.next() {
                Some(value) => url = Some(value.clone()),
                None => return usage("--url takes a value"),
            },
            _ if arg.starts_with("--url=") => url = Some(arg["--url=".len()..].to_string()),
            _ if arg.starts_with('-') && arg != "-" => return usage(&format!("unknown option {arg}")),
            _ => paths.push(arg.clone()),
        }
    }
    if paths.is_empty() {
        return usage("name a .sql file, a directory, or - for standard input");
    }
    if watch && paths.iter().any(|p| p == "-") {
        return usage("--watch checks files as they're saved, and - reads standard input once");
    }
    let target = match Target::read("lint", None, &paths, url) {
        Ok(target) => target,
        Err(message) => return fail(&message),
    };
    if let Some(why) = unplanned(target.dialect) {
        eprintln!("reylo lint: {why}");
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    if watch {
        return runtime.block_on(watch_all(target, &paths));
    }
    runtime.block_on(async {
        let mut session = match target.open().await {
            Ok(session) => session,
            Err(message) => return fail(&message),
        };
        match lint_all(&target, &mut session).await {
            Ok((code, lines)) => {
                for line in lines {
                    println!("{line}");
                }
                code
            }
            Err(message) => fail(&message),
        }
    })
}

/// Why the database's plans aren't read, where they aren't: its statements are checked for errors
/// alone. ClickHouse's one index is the sort key its parts are stored in, and an analytic query
/// reads every part of a table as its ordinary plan, so there is nothing to check there.
fn unplanned(dialect: &str) -> Option<&'static str> {
    match dialect {
        "clickhouse" => Some("ClickHouse is checked for errors alone: its only index is the sort key, and reading a whole table is normal there"),
        "sqlserver" => Some("SQL Server is checked for errors alone: its query plans aren't read yet"),
        _ => None,
    }
}

/// The lines a check of every statement prints, and its exit code; or a failure no later statement
/// can be read past, which exits with 2.
async fn lint_all(target: &Target, session: &mut Session) -> Result<(i32, Vec<String>), String> {
    let (dialect, total) = (target.dialect, target.inputs.len());
    let plans = unplanned(dialect).is_none();
    let version = DialectVersion { name: dialect.to_string(), version: session.version().to_string() };
    let mut out = Vec::new();
    let (mut scanning, mut unread, mut partial) = (0, 0, 0);
    for input in &target.inputs {
        let (descriptor, analysis) = check(session, &input.sql, &version, dialect, &target.project).await.map_err(|failure| failed(input, &failure))?;
        // A statement the database refuses has no plan to read.
        if !descriptor.diagnostics.is_empty() {
            unread += 1;
            out.extend(reported(input.file.as_deref(), &input.sql, &descriptor.diagnostics));
            continue;
        }
        let Some(analysis) = analysis.filter(|_| plans) else { continue };
        let planned = session.scans(&input.sql, &analysis).await.map_err(|failure| failed(input, &failure))?;
        if !planned.scans.is_empty() {
            scanning += 1;
        }
        out.extend(crate::scans::reported(dialect, input.file.as_deref(), &input.sql, &planned.scans, false));
        if let Some(why) = planned.unchecked {
            partial += 1;
            out.push(paint("dim", &format!("» {} stopped planning {} {why}", crate::scans::database_name(dialect), input.file.as_deref().unwrap_or("the statement"))));
        }
    }
    let statements = |n: usize| if n == 1 { "1 statement".to_string() } else { format!("{n} statements") };
    if scanning + unread > 0 {
        out.push(String::new());
    }
    if scanning > 0 {
        let read = if scanning == 1 { "reads" } else { "read" };
        out.push(format!("{} Missing indexes: {scanning} of {} {read} every row of a table", paint("red", "✗"), statements(total)));
    }
    if unread > 0 {
        let has = if unread == 1 { "has" } else { "have" };
        out.push(format!("{} Not checked: {} {has} an error", paint("red", "✗"), statements(unread)));
    }
    if scanning + unread == 0 {
        if !plans {
            out.push(format!("{} No errors in {}", paint("green", "✓"), statements(total)));
        } else if total > partial {
            // A statement MySQL planned only in part is no statement every filter of which an index serves.
            out.push(format!("{} An index can serve every filter and join in {}", paint("green", "✓"), statements(total - partial)));
        }
    }
    Ok((i32::from(scanning + unread > 0), out))
}

/// `reylo lint --watch`: checks every statement, then again each time one of the files `paths`
/// names is saved, added or removed, until it is stopped. Each pass prints under the time it ran, as
/// `reylo db push --watch` prints each push. The files are searched for again for each pass, and the
/// session forgets the schema it read, so a pass sees the database as it then is. A database that
/// can't be reached is said, and opened again on the next save.
async fn watch_all(mut target: Target, paths: &[String]) -> i32 {
    println!("{}", paint("dim", &format!("Watching {} (checks on save, Ctrl-C to stop)", paths.join(" "))));
    let mut session: Option<Session> = None;
    // Why the files can't be checked, where the last search found none or couldn't read one.
    let mut unread: Option<String> = None;
    let mut before = snapshot(paths, &target.cwd);
    loop {
        let mut lines = Vec::new();
        if let Some(message) = &unread {
            lines.push(format!("{} {message}", paint("red", "✗")));
        } else {
            if session.is_none() {
                match target.open().await {
                    Ok(opened) => session = Some(opened),
                    Err(message) => lines.push(format!("{} {message}", paint("red", "✗"))),
                }
            }
            if let Some(open) = session.as_mut() {
                open.forget();
                match lint_all(&target, open).await {
                    Ok((_, out)) => lines = out,
                    Err(message) => {
                        lines.push(format!("{} {message}", paint("red", "✗")));
                        session = None;
                    }
                }
            }
        }
        println!();
        println!("{}", paint("dim", &clock()));
        for line in &lines {
            println!("{line}");
        }
        // Until a file changes, and a moment longer, so an editor's save of several files is one
        // pass. A save during the pass is checked at once.
        loop {
            if snapshot(paths, &target.cwd) != before {
                tokio::time::sleep(Duration::from_millis(150)).await;
                break;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        before = snapshot(paths, &target.cwd);
        unread = match crate::analyze::files(paths, &target.cwd) {
            Ok(inputs) => {
                target.inputs = inputs;
                None
            }
            Err(message) => Some(message),
        };
    }
}

/// Each `.sql` file `paths` names, as the search finds them, with when it was last written and its
/// length; or why a path can't be searched.
fn snapshot(paths: &[String], cwd: &Path) -> Vec<Result<(PathBuf, Option<SystemTime>, u64), String>> {
    paths
        .iter()
        .flat_map(|path| match reylo_build::files::sql_files(path, cwd) {
            Ok(found) => found
                .files
                .into_iter()
                .map(|file| {
                    let meta = std::fs::metadata(&file).ok();
                    let (at, len) = (meta.as_ref().and_then(|m| m.modified().ok()), meta.map_or(0, |m| m.len()));
                    Ok((file, at, len))
                })
                .collect::<Vec<_>>(),
            Err(why) => vec![Err(why)],
        })
        .collect()
}

fn usage(message: &str) -> i32 {
    eprintln!("reylo lint: {message}\n\n{USAGE}");
    2
}

fn fail(message: &str) -> i32 {
    eprintln!("reylo lint: {message}");
    2
}
