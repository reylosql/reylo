//! The project's migrations, run from the app: `reylo::migrate!()` holds the migrations, the lock
//! and `schema.sql` of the project's `reylo/` directory as the build read them, `.run(&pool)` runs
//! `reylo migrate deploy` with them on the pool's database, and `.status(&pool)` runs
//! `reylo migrate status`. Both are the command's own code (`reylo-migrate`), built without the
//! shadow databases and the diff engine the command line carries, on one connection of the pool's.
//!
//! The connection is the pool's, with two differences from what the app's queries get. On MySQL it
//! runs with the server's own `sql_mode` and time zone, as the command line does, rather than with
//! the ones sqlx sets (`PIPES_AS_CONCAT`, which makes `||` concatenate, and UTC), so a migration
//! means what it meant when `reylo migrate` checked it. And a deploy on Postgres or MySQL closes it
//! once it is done rather than handing it back to the pool, since a migration's `SET` would outlive
//! the run on it; SQLite's goes back, with `foreign_keys` as it was, since closing the last
//! connection of an in-memory database deletes it.

#[cfg(feature = "_sqlx")]
mod on_sqlx;
#[cfg(feature = "tiberius_0_13")]
pub(crate) mod on_tiberius;
#[cfg(feature = "tokio_postgres_0_7")]
pub(crate) mod on_tokio;

#[cfg(feature = "_sqlx")]
pub use on_sqlx::Database;
use reylo_migrate::commands::HostRun;
use reylo_migrate::{Embedded, Options};
use std::path::PathBuf;
use std::sync::Arc;

/// The project's migrations, its lock and its `schema.sql`, as `reylo::migrate!()` compiled them
/// into the crate.
#[derive(Clone, Copy, Debug)]
pub struct Migrator {
    home: &'static str,
    files: &'static [(&'static str, &'static str)],
    lock: Option<&'static str>,
    schema: Option<&'static str>,
    /// The project file's `migrate.exclude` as the build read it, JSON.
    exclude: &'static str,
    /// Whether [`run`](Migrator::run) compares the database with what the migrations and the last
    /// run left, as `reylo migrate deploy` does without `--no-drift-check`.
    drift_check: bool,
}

impl Migrator {
    #[doc(hidden)]
    pub const fn __new(home: &'static str, files: &'static [(&'static str, &'static str)], lock: Option<&'static str>, schema: Option<&'static str>, exclude: &'static str) -> Migrator {
        Migrator { home, files, lock, schema, exclude, drift_check: true }
    }

    /// Whether [`run`](Migrator::run) compares the database with what the migrations and the last
    /// run left, which it does unless told otherwise. Off, as `reylo migrate deploy --no-drift-check`,
    /// it runs what is pending on a database that holds another app's objects too: it still refuses a
    /// migration edited, removed or reordered since the database ran it, which it reads from the
    /// history, never from the database's schema.
    pub const fn drift_check(self, on: bool) -> Migrator {
        Migrator { drift_check: on, ..self }
    }

    /// Runs `reylo migrate deploy` on the pool's database: each locked migration it hasn't run, in
    /// the lock's order, each in a transaction with its row in the history table. Resolves to the
    /// names of those it ran, none where it had run them all.
    ///
    /// It refuses, running nothing, where the command would: a migration the lock doesn't list
    /// (a draft), one edited since the database ran it or deleted before one the build has, a lock
    /// a merge left conflicted, and a database whose schema was changed by hand since the last
    /// deploy. A database that ran migrations after all of the build's, as after a rollback, runs
    /// nothing, with a warning on stderr. A migration that fails rolls
    /// back with its row, and those before it stay applied ([`Error::applied`]). The error says why,
    /// as the command prints it, and [`problems`](Error::problems) lists each refusal with its fix.
    ///
    /// A deploy holds the database's migration lock while it runs, the command line's too, so two
    /// instances of the app starting at once run each migration once.
    #[cfg(feature = "_sqlx")]
    pub async fn run<DB: Database>(&self, pool: &crate::sqlx::Pool<DB>) -> Result<Vec<String>, Error> {
        on_sqlx::on(self, pool, Command::Deploy).await.and_then(deployed)
    }

    /// Runs `reylo migrate status` on the pool's database: each migration with whether it ran, and
    /// what the command checks beside them. [`Status::is_current`] says whether the database has
    /// run every migration the build holds, with nothing out of step; its `Display` is what the
    /// command prints. Status changes nothing and takes no lock.
    #[cfg(feature = "_sqlx")]
    pub async fn status<DB: Database>(&self, pool: &crate::sqlx::Pool<DB>) -> Result<Status, Error> {
        on_sqlx::on(self, pool, Command::Status).await.map(Status::of)
    }

    /// The run's options, on the database at `url`, as its messages show it.
    pub(crate) fn options(&self, url: String) -> Options {
        let home = PathBuf::from(self.home);
        Options {
            url,
            shadow_url: None,
            dir: home.join("migrations"),
            schema: home.join("schema.sql"),
            declared: None,
            lock: home.join(reylo_migrate::lock::LOCK),
            cache: home.join(".cache"),
            // A relative SQLite path is the process's, as sqlx opens it.
            root: PathBuf::new(),
            embedded: Some(Arc::new(Embedded {
                files: self.files.iter().map(|(name, text)| (name.to_string(), text.to_string())).collect(),
                lock: self.lock.map(String::from),
                schema: self.schema.map(String::from),
                // The macro refuses the lock's name before 0.8.0 as it compiles.
                old_lock: false,
            })),
            exclude: serde_json::from_str(self.exclude).unwrap_or_default(),
            strict_checks: true,
            drift_check: self.drift_check,
        }
    }
}

/// What a deploy answers: the names of the migrations it ran, or why it ran none or stopped.
pub(crate) fn deployed(run: HostRun) -> Result<Vec<String>, Error> {
    let listed = run.result.as_ref().and_then(|r| r["migrations"].as_array()).map(Vec::as_slice).unwrap_or_default();
    let with = |state: &str| -> Vec<String> { listed.iter().filter(|m| m["state"] == state).filter_map(|m| m["name"].as_str().map(String::from)).collect() };
    let applied = with("applied");
    if run.code != 0 {
        // A migration that failed leads, with its error, then the log of what ran before it.
        let lead = match listed.iter().find(|m| m["state"] == "failed") {
            Some(m) => format!("reylo migrate deploy failed: {}: {}", m["name"].as_str().unwrap_or_default(), m["error"].as_str().unwrap_or("failed")),
            None => "reylo migrate deploy refused:".to_string(),
        };
        return Err(Error::stopped(&lead, &run, applied));
    }
    // A database ahead of the build, as after a rollback, as `migrate` in JavaScript warns of it.
    let ahead: Vec<&str> = run.result.as_ref().and_then(|r| r["ahead"].as_array()).map(|a| a.iter().filter_map(|n| n.as_str()).collect()).unwrap_or_default();
    if !ahead.is_empty() {
        eprintln!("reylo: this database ran {} this code doesn't have, so nothing runs: {}", if ahead.len() == 1 { "a migration".to_string() } else { format!("{} migrations", ahead.len()) }, ahead.join(", "));
    }
    Ok(applied)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Deploy,
    Status,
}

/// Postgres's error as the run reads it: its message with its detail and hint after it, as the command line
/// writes them, its code, and the constraint, schema, table and column it names, by which the run tells
/// which constraint a row broke.
#[cfg(feature = "postgres")]
fn pg_failed(message: &str, detail: Option<&str>, hint: Option<&str>, code: &str, named: [Option<&str>; 4]) -> reylo_migrate::Error {
    let detail = detail.map(|d| format!(" ({d})")).unwrap_or_default();
    // The server's hint is often the way out.
    let hint = hint.map(|h| format!(". {h}")).unwrap_or_default();
    let [constraint, schema, table, column] = named.map(|name| name.map(String::from));
    reylo_migrate::Error { message: format!("{message}{detail}{hint}"), code: Some(code.into()), fields: Some(Box::new(reylo_migrate::Fields { constraint, schema, table, column })) }
}

/// What `reylo migrate status` found: each migration with whether the database ran it, and the
/// problems it checks for beside them. `Display` writes it as the command prints it.
#[derive(Clone, Debug)]
pub struct Status {
    migrations: Vec<MigrationStatus>,
    problems: Vec<Problem>,
    lines: Vec<String>,
    current: bool,
}

impl Status {
    fn of(run: HostRun) -> Status {
        let listed = run.result.as_ref().and_then(|r| r["migrations"].as_array()).map(Vec::as_slice).unwrap_or_default();
        let migrations = listed
            .iter()
            .map(|m| MigrationStatus {
                name: m["name"].as_str().unwrap_or_default().to_string(),
                state: match m["state"].as_str() {
                    Some("applied") => State::Applied,
                    Some("pending") => State::Pending,
                    Some("edited") => State::Edited,
                    Some("missing") => State::Missing,
                    Some("running") => State::Running,
                    _ => State::CutOff,
                },
                applied_at: m["applied_at"].as_str().map(String::from),
            })
            .collect();
        Status { migrations, problems: problems(&run.problems), lines: run.lines, current: run.code == 0 }
    }
    /// Whether the database has run every migration the build holds, none of them edited or
    /// deleted since, with nothing else out of step.
    pub fn is_current(&self) -> bool {
        self.current
    }
    /// Each migration the database ran, in the order it ran them, then each it hasn't.
    pub fn migrations(&self) -> &[MigrationStatus] {
        &self.migrations
    }
    /// The names of the migrations the database hasn't run.
    pub fn pending(&self) -> impl Iterator<Item = &str> {
        self.migrations.iter().filter(|m| m.state == State::Pending).map(|m| m.name.as_str())
    }
    /// What would stop a deploy, each with its fix.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.lines.join("\n"))
    }
}

/// A migration, as `reylo migrate status` lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MigrationStatus {
    pub name: String,
    pub state: State,
    /// When the database ran it, as the history table holds it, in UTC.
    pub applied_at: Option<String>,
}

/// Whether the database ran a migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum State {
    /// It ran, and the build holds it as it ran.
    Applied,
    /// It hasn't run.
    Pending,
    /// It ran, and the build's text of it isn't the text that ran.
    Edited,
    /// It ran, and the build doesn't hold it.
    Missing,
    /// Its run was cut off before it finished: `reylo migrate deploy --dry-run` says whether it
    /// landed, but on MySQL, where a truncate shows nothing either way, `.run()` refuses until
    /// `reylo migrate history push` settles it.
    CutOff,
    /// Its row is marked started while another run of `reylo migrate` holds the database (MySQL):
    /// a deploy may be running it now.
    Running,
}

/// One reason `reylo migrate` refuses, with what fixes it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Problem {
    /// What kind of problem it is, as `reylo migrate --json` names it: `migration-draft`,
    /// `applied-migration-edited`.
    pub code: String,
    pub title: String,
    pub detail: Vec<String>,
    pub notes: Vec<String>,
    pub fixes: Vec<Fix>,
}

/// A way to fix a problem: what it does, and the commands that do it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Fix {
    pub what: String,
    pub commands: Vec<String>,
}

fn problems(values: &[serde_json::Value]) -> Vec<Problem> {
    let texts = |v: &serde_json::Value| v.as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
    values
        .iter()
        .map(|p| Problem {
            code: p["code"].as_str().unwrap_or_default().to_string(),
            title: p["title"].as_str().unwrap_or_default().to_string(),
            detail: texts(&p["detail"]),
            notes: texts(&p["notes"]),
            fixes: p["fixes"].as_array().map(|fixes| fixes.iter().map(|f| Fix { what: f["what"].as_str().unwrap_or_default().to_string(), commands: texts(&f["commands"]) }).collect()).unwrap_or_default(),
        })
        .collect()
}

/// Why `reylo::migrate!()` ran nothing, or stopped: a refusal, a migration that failed, or the
/// database out of reach. `Display` says it as the command line prints it.
#[derive(Clone, Debug)]
pub struct Error {
    message: String,
    problems: Vec<Problem>,
    applied: Vec<String>,
}

impl Error {
    fn new(message: String) -> Error {
        Error { message, problems: Vec::new(), applied: Vec::new() }
    }
    fn of(e: reylo_migrate::Error) -> Error {
        Error::new(format!("reylo::migrate!(): {e}"))
    }
    fn stopped(lead: &str, run: &reylo_migrate::commands::HostRun, applied: Vec<String>) -> Error {
        let lines: Vec<&str> = run.lines.iter().map(String::as_str).skip_while(|l| l.is_empty()).collect();
        Error { message: format!("{lead}\n{}", lines.join("\n")), problems: problems(&run.problems), applied }
    }
    /// Each reason it refused, with its fix; none where a migration failed or the database was out
    /// of reach.
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }
    /// The migrations this deploy applied before one failed, in order; none where it refused.
    pub fn applied(&self) -> &[String] {
        &self.applied
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
