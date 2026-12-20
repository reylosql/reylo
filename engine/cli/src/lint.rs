//! `reylo lint`: each error in a project's statements, as `reylo analyze` reports it, and each
//! table they read every row of where an index could narrow the read, from the database's own plan
//! of each statement ([`reylo_engine::scans`]), with an exit of 1 when there is one, for CI; and
//! with `--watch`, again on each save.

use crate::analyze::{failed, reported, Input, Sessions, Target, Window};
use reylo_engine::Failure;
use reylo_engine_core::api::utf16_offset;
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::types::{Diagnostic, DialectVersion};
use reylo_migrate::commands::{clock, paint};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

pub const USAGE: &str = "Usage: reylo lint <file.sql | directory | 'glob' | -> ... [--watch]
                  [--url <url>]

Checks each statement against the database, marking the files that pass with ✓
and printing each error as reylo analyze does. On Postgres, MySQL, and SQLite,
it also plans each statement with EXPLAIN and reports filters or joins that read
a whole table without an index. Nothing executes and no rows are needed, so a
development database works.

Directories are searched for .sql files, quoted globs are expanded by Reylo, and
- reads one statement from standard input. ClickHouse and SQL Server are checked
for errors only.

Flags:
  --watch                   Check again each time a file is saved, added, or
                            removed
  --url <url>               Use this database instead of the project's

Exit codes:
  0  No errors or missing indexes
  1  At least one error or unindexed filter or join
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
    // A watch runs until it is stopped, which no CI job does.
    if watch && crate::ci(std::env::var_os("CI").as_deref()) {
        return fail("CI is set, and --watch runs until stopped; run reylo lint without it");
    }
    let target = match Target::read("lint", None, &paths, url.clone()) {
        Ok(target) => target,
        Err(message) => return fail(&message),
    };
    let mut dialects: Vec<Dialect> = Vec::new();
    for dialect in target.databases.iter().map(|d| d.dialect) {
        if !dialects.contains(&dialect) {
            dialects.push(dialect);
        }
    }
    for why in dialects.iter().filter_map(|&d| unplanned(d)) {
        eprintln!("reylo lint: {why}");
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    // ClickHouse's client waits on each request in the thread the watch runs on, where a handler
    // couldn't run until it returned, so Ctrl-C ends that watch at once, as usual; its session holds
    // nothing to remove.
    if watch && dialects.contains(&Dialect::Clickhouse) {
        return runtime.block_on(watch_all(target, &paths, url));
    }
    if watch {
        // Ctrl-C ends the watch by dropping it, so that its sessions close and remove what they made,
        // as a SQLite file's copy. Where the handler can't be set, Ctrl-C ends the process as usual.
        return runtime.block_on(async {
            tokio::select! {
                code = watch_all(target, &paths, url) => code,
                Ok(()) = tokio::signal::ctrl_c() => 130,
            }
        });
    }
    runtime.block_on(async {
        match lint_all(&target, &mut Sessions::default(), &mut |line: String| println!("{line}")).await {
            Ok(code) => code,
            Err(message) => fail(&message),
        }
    })
}

/// Why the database's plans aren't read, where they aren't: its statements are checked for errors
/// only. ClickHouse's one index is the sort key its parts are stored in, and an analytic query
/// reads every part of a table as its ordinary plan, so there is nothing to check there.
fn unplanned(dialect: Dialect) -> Option<&'static str> {
    match dialect {
        Dialect::Clickhouse => Some("ClickHouse is checked for errors only; its sort key is its index, so full-table reads are normal"),
        Dialect::Sqlserver => Some("SQL Server is checked for errors only; query plans aren't read yet"),
        Dialect::Postgres | Dialect::Mysql | Dialect::Sqlite => None,
    }
}

/// Checks every statement, writing each line to `out` as it is found, and returns the exit code;
/// or a failure no later statement can be read past, which exits with 2, after the lines of the
/// statements before it.
async fn lint_all(target: &Target, sessions: &mut Sessions, out: &mut dyn FnMut(String)) -> Result<i32, String> {
    let total = target.inputs.len();
    // Whether every statement was read with a database whose plans are read, which a run with no
    // errors says it checked the indexes of.
    let every_plan = target.inputs.iter().all(|input| unplanned(target.database(input).dialect).is_none());
    let (mut scanning, mut erring, mut partial) = (0, 0, 0);
    let mut window = Window::default();
    for (at, input) in target.inputs.iter().enumerate() {
        let database = target.database(input);
        let dialect = database.dialect;
        let plans = unplanned(dialect).is_none();
        let session = sessions.of(target, input.database).await?;
        let version = DialectVersion { name: dialect.name().to_string(), version: session.version().to_string() };
        let (descriptor, analysis) = window.check(session, target, at, &version).await.map_err(|failure| failed(input, &failure))?;
        // A statement the database refuses has no plan to read.
        if !descriptor.diagnostics.is_empty() {
            erring += 1;
            reported(input.file.as_deref(), &input.sql, &descriptor.diagnostics).into_iter().for_each(&mut *out);
            continue;
        }
        let Some(analysis) = analysis.filter(|_| plans) else {
            passed(input, out);
            continue;
        };
        // A plan stopped at another session's lock on a table the statement names checked nothing:
        // its line says so, and the run goes on, as for an analysis that met the lock.
        let planned = match window.scans(session, &input.sql, &analysis).await {
            Ok(planned) => planned,
            Err(Failure::Locked(message) | Failure::Error(message)) => {
                erring += 1;
                reported(input.file.as_deref(), &input.sql, &[Diagnostic { message, start: 0, end: utf16_offset(&input.sql, input.sql.len()), code: None }]).into_iter().for_each(&mut *out);
                continue;
            }
            Err(failure) => return Err(failed(input, &failure)),
        };
        if !planned.scans.is_empty() {
            scanning += 1;
        } else if planned.unchecked.is_none() {
            passed(input, out);
        }
        crate::scans::reported(dialect, input.file.as_deref(), &input.sql, &planned.scans, false).into_iter().for_each(&mut *out);
        if let Some(why) = planned.unchecked {
            partial += 1;
            out(paint("dim", &format!("» {} stopped planning {} {why}", dialect.title(), input.file.as_deref().unwrap_or("the statement"))));
        }
    }
    let statements = |n: usize| if n == 1 { "1 statement".to_string() } else { format!("{n} statements") };
    if scanning + erring > 0 {
        out(String::new());
    }
    if erring > 0 {
        out(format!("{} Errors in {erring} of {}", paint("red", "✗"), statements(total)));
    }
    if scanning > 0 {
        let read = if scanning == 1 { "reads" } else { "read" };
        out(format!("{} Missing indexes: {scanning} of {} {read} every row of a table", paint("red", "✗"), statements(total)));
    }
    // A statement MySQL planned only in part is no statement every filter of which an index serves.
    let checked = if every_plan { total - partial } else { total };
    if scanning + erring == 0 && checked > 0 {
        // The last line is set off from the files' own, where there are any.
        if target.inputs.iter().any(|input| input.file.is_some()) {
            out(String::new());
        }
        let of = if every_plan { "No errors or missing indexes in" } else { "No errors in" };
        out(format!("{} {of} {}", paint("green", "✓"), statements(checked)));
    }
    Ok(i32::from(scanning + erring > 0))
}

/// The line of a file whose statement has nothing to report. A statement of no file, as standard
/// input's, has nothing to name, and the last line covers it.
fn passed(input: &Input, out: &mut dyn FnMut(String)) {
    if let Some(file) = &input.file {
        out(format!("{} {}", paint("green", "✓"), paint("dim", file)));
    }
}

/// How often a watch looks at the files it checks, and every how many looks it searches the paths
/// again for files added or removed.
const LOOK: Duration = Duration::from_millis(300);
const SEARCH_EVERY: u32 = 7;
/// How long a watch waits on the database to connect before it says it can't. ClickHouse's client,
/// which connects in the thread the watch runs on, gives up after 10 seconds itself.
const PATIENCE: Duration = Duration::from_secs(10);

/// `reylo lint --watch`: checks every statement, then again each time a `.sql` file the paths
/// name is saved, added or removed, or the project file or an env file it reads changes, until
/// it is stopped. Each pass prints under the time it ran, as `reylo db push --watch` prints each
/// push. Nothing asks the database anything between passes, so a database that suspends when idle
/// can. A database that can't be reached is said, and opened again on the next save.
async fn watch_all(mut target: Target, paths: &[String], url: Option<String>) -> i32 {
    println!("{}", paint("dim", &format!("Watching {} (checks on save, Ctrl-C to stop)", listed(paths))));
    let cwd = target.cwd.clone();
    let mut sessions: Option<Sessions> = None;
    // Why a project can't be read, kept until it reads again; and why a path can't, each.
    let mut unreadable: Option<String> = None;
    let mut unread: Vec<String> = Vec::new();
    // Each project's file and env files, even where its database couldn't be read, so that writing
    // the env file it names is seen.
    let mut tracked = target.project_files.clone();
    let mut files = watched(paths, &cwd, &tracked);
    let (mut before, mut project) = (stamps(&files), stamps(&tracked));
    loop {
        println!();
        println!("{}", paint("dim", &clock()));
        for message in unreadable.iter().chain(&unread) {
            println!("{} {message}", paint("red", "✗"));
        }
        if unreadable.is_none() && !target.inputs.is_empty() {
            if sessions.is_none() {
                sessions = opened(&target).await;
            }
            if let Some(open) = sessions.as_mut() {
                open.forget();
                if let Err(message) = lint_all(&target, open, &mut |line: String| println!("{line}")).await {
                    println!("{} {message}", paint("red", "✗"));
                    sessions = None;
                }
            }
        }
        // Until a file changes, and a moment longer, so an editor's save of several files is one
        // pass. A save during the pass is checked at once.
        let mut looks = 0u32;
        loop {
            if stamps(&files) != before {
                tokio::time::sleep(Duration::from_millis(150)).await;
                break;
            }
            looks += 1;
            if looks % SEARCH_EVERY == 0 && watched(paths, &cwd, &tracked) != files {
                break;
            }
            tokio::time::sleep(LOOK).await;
        }
        // A project file or an env file may name another database or change a setting: the
        // projects are read again, and the sessions opened again.
        let fresh = stamps(&tracked) != project || unreadable.is_some();
        // Stamped before they are read, so a save while they are read is checked on the next pass.
        files = watched(paths, &cwd, &tracked);
        (before, project) = (stamps(&files), stamps(&tracked));
        // Each path is searched again, so a new file is checked, a removed one isn't, and a path
        // that can't be read leaves the others checked.
        let mut inputs = Vec::new();
        unread.clear();
        for path in paths {
            match crate::analyze::files(std::slice::from_ref(path), &cwd) {
                Ok((found, ignored)) if found.is_empty() => unread.push(reylo_build::files::none_found(std::slice::from_ref(path), &ignored, &cwd)),
                Ok((found, _)) => inputs.extend(found),
                Err(message) => unread.push(message),
            }
        }
        // Otherwise only a file in a directory no statement was read from before, as a new
        // package's, has its project read.
        let mut read = if fresh { Target::new(url.clone(), cwd.clone()) } else { target.emptied() };
        let known = read.databases.len();
        unreadable = read.add(inputs).err();
        target = read;
        if fresh || target.databases.len() > known {
            sessions = None;
        }
        // A project read for the first time has its files watched from now; one that can't be read
        // leaves those of the projects read before it watched.
        let mut now = target.project_files.clone();
        if unreadable.is_some() {
            now.extend(tracked.iter().filter(|f| !target.project_files.contains(f)).cloned());
        }
        if now != tracked {
            tracked = now;
            files = watched(paths, &cwd, &tracked);
            (before, project) = (stamps(&files), stamps(&tracked));
        }
    }
}

/// The files a watch looks at: the project file and the env files it reads, then each `.sql` file
/// the paths name, as the search finds them.
fn watched(paths: &[String], cwd: &std::path::Path, tracked: &[PathBuf]) -> Vec<PathBuf> {
    let mut files = tracked.to_vec();
    for path in paths {
        if let Ok(found) = reylo_build::files::sql_files(path, cwd) {
            files.extend(found.files);
        }
    }
    files
}

/// A session on each database a statement is read from, or none where one can't be opened, which
/// is said.
async fn opened(target: &Target) -> Option<Sessions> {
    let mut sessions = Sessions::default();
    // Only the databases of the statements read now: a project whose last file was removed is no
    // longer read, and its database, reachable or not, keeps no other project's statements from
    // being checked.
    let mut used: Vec<usize> = Vec::new();
    for at in target.inputs.iter().map(|input| input.database) {
        if !used.contains(&at) {
            used.push(at);
        }
    }
    for at in used {
        match tokio::time::timeout(PATIENCE, sessions.of(target, at)).await {
            Ok(Ok(_)) => {}
            Ok(Err(message)) => {
                println!("{} {message}", paint("red", "✗"));
                return None;
            }
            Err(_) => {
                println!("{} The database took more than {} seconds to connect", paint("red", "✗"), PATIENCE.as_secs());
                return None;
            }
        }
    }
    Some(sessions)
}

/// When each file was last written, and its length; nothing for a file that isn't there.
fn stamps(files: &[PathBuf]) -> Vec<Option<(SystemTime, u64)>> {
    files.iter().map(|file| std::fs::metadata(file).ok().and_then(|m| Some((m.modified().ok()?, m.len())))).collect()
}

/// The paths a watch names, as a sentence lists them.
fn listed(paths: &[String]) -> String {
    match paths {
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [rest @ .., last] => format!("{}, and {last}", rest.join(", ")),
        [] => String::new(),
    }
}

fn usage(message: &str) -> i32 {
    eprintln!("reylo lint: {message}\n\n{USAGE}");
    2
}

fn fail(message: &str) -> i32 {
    eprintln!("reylo lint: {message}");
    2
}
