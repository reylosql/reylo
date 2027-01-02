//! `reylo run`: a project's own scripts, each handed the analysis of its schema and queries as one
//! JSON object on standard input, with this run's terminal and exit code as its own. A script is a
//! name under `scripts:` in `.reylo.yaml`, or a command after `--`.

use crate::generators::{build_command, prepare};
use reylo_engine::project::Project;
use reylo_migrate::child::Signals;
use reylo_migrate::commands::paint;
use reylo_migrate::terminal::Stream;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) const USAGE: &str = "Usage: reylo run <script>... [--url <url>]
       reylo run [<file.sql | directory | 'glob'> ...] [--url <url>]
                 -- <command> [<args>...]

Runs your own scripts, such as a code generator or custom lint rules, with
Reylo's analysis of the database's schema and of every query. A script reads it
from standard input, as one JSON object:

  { \"dialect\": ..., \"root\": ..., \"schema\": ..., \"queries\": [...] }

Name scripts under `scripts:` in .reylo.yaml, and run them in the order you
give, stopping at the first that fails. Quote a script with its arguments:

  scripts:
    zod: [node, scripts/zod.ts]
    lint: [node, scripts/lint.ts]

  reylo run zod lint
  reylo run \"zod --out src/zod.ts\" lint

Everything after -- is one command, run as written. Paths before it choose the
queries it's given, instead of all of them:

  reylo run -- node scripts/zod.ts --out src/zod.ts
  reylo run src/billing -- node scripts/lint.ts

With no arguments, lists the scripts. Reylo reads your queries when the first
script starts. If one has an error, it's printed, and the script isn't started.

Flags:
  --url <url>              Use this database instead of the project's

Exit codes:
  The script's own, once it runs
  1  A query has an error, or can't be read
  2  Can't reach the database, or can't read the command";

/// What the arguments of `reylo run` ask for.
#[derive(Debug, PartialEq)]
enum Asked<'a> {
    Help,
    /// Nothing named: the project's scripts are listed, or the help printed where it has none.
    List,
    Scripts { calls: Vec<Call>, url: Option<String> },
    Command { command: &'a [String], paths: Vec<String>, url: Option<String> },
    /// SQL, which `reylo sql` runs: this command's first job, kept for the scripts that call it so.
    Sql,
}

/// One script, and the arguments it is run with after its own.
#[derive(Debug, PartialEq)]
struct Call {
    name: String,
    args: Vec<String>,
}

/// Runs `reylo run`, or gives none where its arguments are SQL.
pub(crate) fn run(args: &[String]) -> Option<i32> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let env: HashMap<String, String> = std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect();
    // Read once it is needed: SQL is run with the settings `reylo sql` reads, whose errors are its own.
    let project = Project::resolve(&cwd, env.clone());
    let names: Vec<&str> = project.as_ref().map(|p| p.config.scripts.keys().map(String::as_str).collect()).unwrap_or_default();
    let asked = match (asked(args, &names), &project) {
        (Ok(Asked::Sql), _) => return None,
        (Ok(Asked::Help), _) => {
            println!("{USAGE}");
            return Some(0);
        }
        (Ok(asked), _) => asked,
        // A project file that can't be read names no script, which is not what is wrong.
        (Err(_), Err(message)) => return Some(refused(message)),
        (Err(message), Ok(_)) => return Some(refused(&message)),
    };
    let project = match &project {
        Ok(project) => project,
        Err(message) => return Some(refused(message)),
    };
    if let Some(notice) = project.notice() {
        eprintln!("reylo run: {notice}");
    }
    let (steps, paths, url) = match asked {
        Asked::List => {
            if names.is_empty() {
                println!("{USAGE}");
            } else {
                list(&names, project.file.as_deref());
            }
            return Some(0);
        }
        Asked::Scripts { calls, url } => match calls.into_iter().map(|call| Step::named(project, call)).collect::<Result<Vec<_>, _>>() {
            Ok(steps) => (steps, Vec::new(), url),
            Err(message) => return Some(refused(&message)),
        },
        Asked::Command { command, paths, url } => (vec![Step { name: None, command: command.to_vec(), dir: cwd.clone(), env: project.resolved_env() }], paths, url),
        Asked::Help | Asked::Sql => unreachable!("answered above"),
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
    Some(runtime.block_on(run_all(project, &cwd, &env, url, &paths, steps)))
}

fn refused(message: &str) -> i32 {
    eprintln!("reylo run: {message}");
    2
}

/// Reads the arguments, with the names of the project's scripts.
fn asked<'a>(args: &'a [String], names: &[&str]) -> Result<Asked<'a>, String> {
    let (before, command) = match args.iter().position(|arg| arg == "--") {
        Some(at) => (&args[..at], Some(&args[at + 1..])),
        None => (args, None),
    };
    if before.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(Asked::Help);
    }
    let mut url: Option<String> = None;
    let mut given: Vec<&String> = Vec::new();
    let mut unknown: Option<usize> = None;
    // Whether a flag of `reylo sql` is among them.
    let mut sql_flag = false;
    let mut rest = before.iter().enumerate();
    while let Some((at, arg)) = rest.next() {
        if arg == "--url" {
            match rest.next() {
                Some((_, value)) if !value.is_empty() && !value.starts_with('-') => url = Some(value.clone()),
                _ => return Err("--url takes a database URL (reylo run --help)".into()),
            }
        } else if let Some(value) = arg.strip_prefix("--url=") {
            url = Some(value.to_string()).filter(|value| !value.is_empty());
            if url.is_none() {
                return Err("--url takes a database URL (reylo run --help)".into());
            }
        } else if arg.starts_with('-') {
            unknown = unknown.or(Some(at));
            let flag = arg.split('=').next().unwrap_or_default();
            if SQL_FLAGS.contains(&flag) {
                sql_flag = true;
                if flag == arg {
                    rest.next();
                }
            }
        } else {
            given.push(arg);
        }
    }
    if let Some(command) = command {
        if let Some(at) = unknown {
            return Err(format!("unknown option {} (reylo run --help)", before[at]));
        }
        // What comes before the dashes is a path, where npm's own `run` takes a script's name.
        if let Some(name) = given.iter().find(|arg| names.contains(&arg.as_str())) {
            return Err(format!("{name} is a script, and what comes before -- is a path: quote a script with its arguments, as reylo run \"{name} --flag\""));
        }
        if command.first().is_none_or(|program| program.trim().is_empty()) {
            return Err("-- needs a command to run, as reylo run -- node scripts/lint.ts".into());
        }
        return Ok(Asked::Command { command, paths: given.into_iter().cloned().collect(), url });
    }
    let first = |arg: &str| arg.split_whitespace().next().unwrap_or_default().to_string();
    let is_script = |name: &str| names.contains(&name);
    if !given.iter().any(|arg| is_script(&first(arg))) && given.iter().all(|arg| is_sql(arg)) && (sql_flag || !given.is_empty()) {
        return Ok(Asked::Sql);
    }
    // What follows a script unquoted could be its argument or another script. The message shows no
    // argument's value, which may be a secret.
    let script_before = |at: usize| before[..at].iter().rfind(|arg| is_script(arg));
    if let Some(at) = unknown {
        let flag = before[at].split('=').next().unwrap_or_default();
        if SQL_FLAGS.contains(&flag) && script_before(at).is_none() {
            return Err(format!("{flag} is a flag of reylo sql, which runs SQL (reylo sql --help)"));
        }
        return Err(match script_before(at) {
            Some(script) => format!("unknown option {flag}: to pass it to {script}, quote the two together, as reylo run \"{script} {flag}\""),
            None => format!("unknown option {flag} (reylo run --help)"),
        });
    }
    let calls = given.iter().map(|arg| call(arg)).collect::<Result<Vec<_>, _>>()?;
    if let Some(at) = calls.iter().position(|call| !is_script(&call.name)) {
        let name = &calls[at].name;
        let known = match (names.is_empty(), at.checked_sub(1).map(|before| &calls[before].name)) {
            (true, _) => "name one under `scripts:` in .reylo.yaml, or pass -- <command>".to_string(),
            (false, None) => format!("use {}", names.join(", ")),
            (false, Some(script)) => format!("use {}; to pass it to {script}, quote the two together, as reylo run \"{script} {name}\"", names.join(", ")),
        };
        return Err(format!("no script {name}: {known}. For SQL, use reylo sql"));
    }
    Ok(if calls.is_empty() { Asked::List } else { Asked::Scripts { calls, url } })
}

/// The flags of `reylo sql`, each of which takes a value.
const SQL_FLAGS: [&str; 3] = ["--file", "-f", "--format"];

/// The words a statement opens with, on any database, by which SQL given to this command is told
/// from a script's name mistyped: anything else is refused, since a database may run the name of a
/// procedure alone, and take what follows `--` for a comment. It goes with [`Asked::Sql`].
const OPENERS: &str = " alter analyze attach begin call comment copy create declare delete desc describe detach do drop exec execute explain grant if insert merge optimize pragma refresh reindex rename replace revoke select set show table truncate update use vacuum values with ";

/// Whether an argument is SQL: a comment, or a statement's first word with more of the statement
/// after it. A word alone may be a script's name, and so may one a flag follows.
fn is_sql(text: &str) -> bool {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '(' || c == ';');
    let word: String = text.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    let after = &text[word.len()..];
    text.starts_with("/*") || (!word.is_empty() && OPENERS.contains(&format!(" {} ", word.to_lowercase())) && (after.starts_with("/*") || !after.starts_with(['-', ':', '.', '/'])) && !after.trim_start().starts_with("--") && !after.trim().is_empty())
}

/// A script and its arguments, as one argument of `reylo run` names them.
fn call(text: &str) -> Result<Call, String> {
    let mut words = words(text)?.into_iter();
    let name = words.next().ok_or("a script's name is empty (reylo run --help)")?;
    Ok(Call { name, args: words.collect() })
}

/// The words of a script's call, cut at spaces but those between quotes, single or double. No other
/// character means anything, a backslash included, which a Windows path holds.
fn words(text: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut open: Option<char> = None;
    for c in text.chars() {
        match open {
            Some(quote) if c == quote => open = None,
            None if c == '"' || c == '\'' => {
                open = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => out.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    if let Some(quote) = open {
        // The name alone: an argument's value may be a secret.
        return Err(format!("{quote} is never closed in the arguments of {}", out.first().map_or("a script", String::as_str)));
    }
    out.extend(word);
    Ok(out)
}

/// The project's scripts by name alone, since a command may hold a variable's value, such as a token.
fn list(names: &[&str], file: Option<&Path>) {
    println!("Scripts in {}:", file.and_then(Path::file_name).map_or(".reylo.yaml".into(), |name| name.to_string_lossy()));
    for name in names {
        println!("  {name}");
    }
    println!("{}\n{}", paint("dim", "To run one:"), paint("cyan", &format!("  reylo run {}", names[0])));
}

/// One command to run.
struct Step {
    /// The script's name, or none for a command after `--`.
    name: Option<String>,
    command: Vec<String>,
    dir: PathBuf,
    env: HashMap<String, String>,
}

impl Step {
    /// The script a call names, from the project's root, with the arguments it was called with.
    fn named(project: &Project, call: Call) -> Result<Step, String> {
        project.script(&call.name)?;
        let env = project.command_env(&format!("scripts.{}", call.name)).map_err(|why| format!("script `{}` runs a command {why}", call.name))?;
        let mut command = project.config.scripts[&call.name].clone();
        command.extend(call.args);
        Ok(Step { name: Some(call.name), command, dir: project.root.clone(), env })
    }

    /// Whether it runs a command of Reylo's own, such as `[reylo, generate:typescript, ...]`: this
    /// reylo's, which reads the database itself, so that it is handed nothing.
    fn is_reylo(&self) -> bool {
        self.command[0] == "reylo"
    }
}

/// Runs each step in turn, up to the first that fails, and gives its exit code. The analysis is made
/// once for them all, when the first that reads it runs, and again after a step of Reylo's own,
/// which may have changed the database, as `[reylo, migrate, dev]` does.
async fn run_all(project: &Project, cwd: &Path, env: &HashMap<String, String>, url: Option<String>, paths: &[String], steps: Vec<Step>) -> i32 {
    let several = steps.len() > 1;
    if !paths.is_empty() && steps.iter().any(Step::is_reylo) {
        return refused("paths choose the queries a script is given, and a reylo command reads the ones in its own arguments");
    }
    let mut analysis: Option<Arc<str>> = None;
    // Listened for from the first script on: until then a signal ends this run, as it does any.
    let mut signals: Option<Signals> = None;
    let mut steps = steps.into_iter().peekable();
    while let Some(step) = steps.next() {
        let command = if step.is_reylo() {
            match reylo(project, &step, url.as_deref()) {
                Ok(command) => command,
                Err(message) => return refused(&message),
            }
        } else {
            if analysis.is_none() {
                let made = prepare("reylo run", project, cwd, env, url.clone(), paths);
                let made = match &mut signals {
                    None => made.await,
                    Some(signals) => tokio::select! {
                        biased;
                        signal = signals.next() => return 128 + signal,
                        made = made => made,
                    },
                };
                match made {
                    Ok(prepared) => match serde_json::to_string(&prepared.params(project)) {
                        Ok(text) => analysis = Some(text.into()),
                        Err(e) => return refused(&format!("cannot write the analysis as JSON: {e}")),
                    },
                    Err(code) => return code,
                }
            }
            build_command(&step.command[0], &step.command[1..], &step.dir, &project.root, &step.env)
        };
        let input = analysis.clone().filter(|_| !step.is_reylo());
        // The npm package's own handshake with this binary is not one for a reylo the script runs.
        let mut command = tokio::process::Command::from(command);
        if !step.is_reylo() {
            command.env_remove(crate::matched::MATCHED);
        }
        // One that came while the analysis was made, which a database's client may hold the thread for.
        if let Some(signals) = &mut signals {
            if let Some(signal) = signals.pending().await {
                return 128 + signal;
            }
        }
        let ended = match reylo_migrate::child::run(command, input, signals.get_or_insert_with(Signals::new)).await {
            Ok(ended) => ended,
            Err(e) => return refused(&format!("cannot run {}: {e}", step.command[0])),
        };
        if step.is_reylo() {
            analysis = None;
        }
        let code = ended.code;
        // A run told to stop starts no other script, however well the one it stopped took it.
        if let (0, Some(signal), Some(_)) = (code, ended.signal, steps.peek()) {
            return 128 + signal;
        }
        if code != 0 {
            if let Some(name) = step.name.filter(|_| several) {
                eprintln!("{} The script {name} exited with code {code}", Stream::Stderr.paint("bold red", "✗"));
            }
            return code;
        }
    }
    0
}

/// A step that runs Reylo, as this reylo, from the project's root, with the run's `--url`.
fn reylo(project: &Project, step: &Step, url: Option<&str>) -> Result<std::process::Command, String> {
    let exe = crate::generators::program(step.command.get(1).map(String::as_str)).map_err(|e| format!("cannot find the reylo binary to run: {e}"))?;
    let mut command = std::process::Command::new(exe);
    command.current_dir(&step.dir).env(crate::matched::MATCHED, "1");
    // It reads the project's env files itself, by its own rules: a value of one handed to it as the
    // process's own would win over another package's, and turn on what an env file can't.
    if let Some(running) = step.env.get(reylo_engine::project::RUNNING) {
        command.env(reylo_engine::project::RUNNING, running);
    }
    // A relative REYLO_CONFIG, read from the working directory, is written out in full.
    if let (true, Some(file)) = (std::env::var("REYLO_CONFIG").is_ok_and(|config| !config.is_empty()), &project.file) {
        command.env("REYLO_CONFIG", file);
    }
    if let Some(url) = url {
        // Before a command of its own, which takes the arguments after its `--`.
        let own = step.command.iter().skip(1).position(|arg| arg == "--").unwrap_or(step.command.len() - 1);
        let (before, after) = step.command[1..].split_at(own);
        if before.iter().any(|arg| arg == "--url" || arg.starts_with("--url=")) {
            return Err(format!("--url would replace the one {} names in its own command; leave one of them out", step.name.as_deref().unwrap_or("the command")));
        }
        // A URL the engine's analysis doesn't read, as libSQL's, is a command's own to read or refuse.
        // A bare path would be another file from the project's root, where the command runs.
        let url = match crate::named_url(url) {
            Err(_) if url.contains("://") => url.to_string(),
            named => named?,
        };
        command.args(before).arg("--url").arg(url).args(after);
    } else {
        command.args(&step.command[1..]);
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::{asked, words, Asked, Call, USAGE};

    fn read(args: &[&str], names: &[&str]) -> Result<String, String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        asked(&args, names).map(|asked| match asked {
            Asked::Scripts { calls, url } => format!("{}{}", calls.iter().map(|Call { name, args }| format!("{name}{args:?}")).collect::<Vec<_>>().join(" "), url.map(|url| format!(" at {url}")).unwrap_or_default()),
            Asked::Command { command, paths, url } => format!("{command:?} over {paths:?}{}", url.map(|url| format!(" at {url}")).unwrap_or_default()),
            other => format!("{other:?}"),
        })
    }

    #[test]
    fn each_argument_is_a_script_and_its_own_arguments() {
        let names = ["lint", "zod"];
        assert_eq!(read(&["zod", "lint"], &names).unwrap(), "zod[] lint[]");
        assert_eq!(read(&["zod --out src/zod.ts", "lint"], &names).unwrap(), r#"zod["--out", "src/zod.ts"] lint[]"#);
        assert_eq!(read(&["--url", "sqlite:a.db", "zod"], &names).unwrap(), "zod[] at sqlite:a.db");
        assert_eq!(read(&[], &names).unwrap(), "List");
        assert_eq!(read(&["--help"], &names).unwrap(), "Help");
        // A flag outside the quotes may be a script's argument, whose value may be another script.
        assert_eq!(read(&["lint", "zod", "--out", "x"], &names).unwrap_err(), "unknown option --out: to pass it to zod, quote the two together, as reylo run \"zod --out\"");
        assert_eq!(read(&["zdo"], &names).unwrap_err(), "no script zdo: use lint, zod. For SQL, use reylo sql");
        assert_eq!(read(&["zod", "src/zod.ts"], &names).unwrap_err(), "no script src/zod.ts: use lint, zod; to pass it to zod, quote the two together, as reylo run \"zod src/zod.ts\". For SQL, use reylo sql");
        // No value of an argument is shown, which may be a password.
        assert_eq!(read(&["zod", "--out=secret", "--url", "postgres://u:p@h/d"], &names).unwrap_err(), "unknown option --out: to pass it to zod, quote the two together, as reylo run \"zod --out\"");
        // A name mistyped is never SQL, whatever follows it, nor is a script whose quote is left open.
        assert_eq!(read(&["zdo --out src/zod.ts"], &names).unwrap_err(), "no script zdo: use lint, zod. For SQL, use reylo sql");
        assert_eq!(read(&["src/billing"], &names).unwrap_err(), "no script src/billing: use lint, zod. For SQL, use reylo sql");
        assert_eq!(read(&["vacuum"], &names).unwrap_err(), "no script vacuum: use lint, zod. For SQL, use reylo sql");
        assert_eq!(read(&["zdo", "--file", "seed.sql"], &names).unwrap_err(), "--file is a flag of reylo sql, which runs SQL (reylo sql --help)");
        assert_eq!(read(&["--verbose", "--format", "json", "lint"], &names).unwrap_err(), "unknown option --verbose (reylo run --help)");
        assert_eq!(read(&["vacuum --full"], &names).unwrap_err(), "no script vacuum: use lint, zod. For SQL, use reylo sql");
        assert_eq!(read(&["zod --name it's"], &names).unwrap_err(), "' is never closed in the arguments of zod");
        assert_eq!(read(&["zod"], &[]).unwrap_err(), "no script zod: name one under `scripts:` in .reylo.yaml, or pass -- <command>. For SQL, use reylo sql");
    }

    #[test]
    fn everything_after_the_dashes_is_one_command() {
        assert_eq!(read(&["--", "node", "a.ts", "--out", "my file.ts", "--", "--url", "x"], &["zod"]).unwrap(), r#"["node", "a.ts", "--out", "my file.ts", "--", "--url", "x"] over []"#);
        assert_eq!(read(&["src/billing", "--url=sqlite:a.db", "--", "zod"], &["zod"]).unwrap(), r#"["zod"] over ["src/billing"] at sqlite:a.db"#);
        assert_eq!(read(&["zod", "--", "--out", "x"], &["zod"]).unwrap_err(), "zod is a script, and what comes before -- is a path: quote a script with its arguments, as reylo run \"zod --flag\"");
        assert_eq!(read(&["--"], &[]).unwrap_err(), "-- needs a command to run, as reylo run -- node scripts/lint.ts");
        assert_eq!(read(&["--out", "x", "--", "node"], &[]).unwrap_err(), "unknown option --out (reylo run --help)");
    }

    #[test]
    fn sql_opens_as_a_statement_does() {
        for args in [&["select 1"][..], &["select 1", "select 2"], &["--file", "seed.sql"], &["-f", "seed.sql"], &["select(1)"], &["--format=json", "select 1"], &["insert into t values ('it''s')"], &["select \"a"], &["select/*a*/ 1"], &["select -1"], &["(select 1)"], &["/* a */ select 1"], &["\n  WITH a as (select 1) select * from a"]] {
            assert_eq!(read(args, &["zod"]).unwrap(), "Sql", "{args:?}");
        }
        // A script of the name wins.
        assert_eq!(read(&["analyze users"], &["analyze"]).unwrap(), r#"analyze["users"]"#);
    }

    #[test]
    fn a_calls_words_are_cut_at_spaces_outside_quotes() {
        assert_eq!(words(r#"zod --out "my file.ts" --name '' C:\a\b x'y z'"#).unwrap(), ["zod", "--out", "my file.ts", "--name", "", r"C:\a\b", "xy z"]);
        assert_eq!(words("zod 'a").unwrap_err(), "' is never closed in the arguments of zod");
    }

    #[test]
    fn the_help_fits_80_columns() {
        for line in USAGE.lines() {
            assert!(line.chars().count() <= 80, "{line}");
        }
    }
}
