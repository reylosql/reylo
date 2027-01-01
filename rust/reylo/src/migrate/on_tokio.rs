//! `reylo::tokio_postgres::migrate!()`: a run on a client the app connected, which it leaves open.

use super::{deployed, pg_failed, Command, Error, Status};
use futures_util::{future, FutureExt};
use reylo_migrate::asked::{self, Ask};
use reylo_migrate::commands::HostRun;
use reylo_migrate::db::Row;
use reylo_migrate::Dialect;
use tokio_postgres::types::{ToSql, Type};
use tokio_postgres::{Client, SimpleQueryMessage};

/// The project's migrations, its lock and its `schema.sql`, as `reylo::tokio_postgres::migrate!()` compiled
/// them into the crate.
#[derive(Clone, Copy, Debug)]
pub struct Migrator(super::Migrator);

impl Migrator {
    #[doc(hidden)]
    pub const fn __new(home: &'static str, files: &'static [(&'static str, &'static str)], lock: Option<&'static str>, schema: Option<&'static str>, exclude: &'static str) -> Migrator {
        Migrator(super::Migrator::__new(home, files, lock, schema, exclude))
    }

    /// Whether [`run`](Migrator::run) compares the database with what the migrations and the last run
    /// left, which it does unless told otherwise. Off, as `reylo migrate deploy --no-drift-check`, it runs
    /// what is pending on a database that holds another app's objects too.
    pub const fn drift_check(self, on: bool) -> Migrator {
        Migrator(self.0.drift_check(on))
    }

    /// Runs `reylo migrate deploy` on the client's database: each locked migration it hasn't run, in the
    /// lock's order, each in a transaction with its row in the history table. Resolves to the names of
    /// those it ran, none where it had run them all.
    ///
    /// It refuses what the command does, running nothing. A migration that fails rolls back with its row,
    /// and those before it stay applied ([`Error::applied`]). The error says why, as the command prints it,
    /// and [`problems`](Error::problems) lists each refusal with its fix.
    ///
    /// A deploy holds the database's migration lock while it runs, so two instances of the app starting at
    /// once run each migration once. The lock is the session's: connect to the server itself, not through a
    /// transaction pooler. A migration's own `set` stays on the client, as any statement's would.
    pub async fn run(&self, client: &mut Client) -> Result<Vec<String>, Error> {
        self.on(client, Command::Deploy).await.and_then(deployed)
    }

    /// Runs `reylo migrate status` on the client's database: each migration with whether it ran, and what
    /// the command checks beside them. It changes nothing and takes no lock.
    pub async fn status(&self, client: &mut Client) -> Result<Status, Error> {
        self.on(client, Command::Status).await.map(Status::of)
    }

    /// The client is borrowed for the whole run, so that no other task's query lands in a migration's
    /// transaction.
    async fn on(&self, client: &mut Client, command: Command) -> Result<HostRun, Error> {
        let client = &*client;
        let who = rows(client, &format!("select current_user as name, current_database() as database, now() <> statement_timestamp() as inside, {} as back", reylo_migrate::pg_settings())).await.map_err(|e| Error::of(failed(e)))?;
        let who = who.first().ok_or_else(|| Error::new("reylo::tokio_postgres::migrate!(): the server didn't say which database this is".into()))?;
        // A transaction the app began: the run's own `begin` and `commit` would end it.
        if command == Command::Deploy && who.text("inside") == "t" {
            return Err(Error::new("reylo::tokio_postgres::migrate!(): the client is in a transaction, which a run would commit with its own: end it first, or pass another client".into()));
        }
        let options = self.0.options(format!("postgres://{}@/{}", who.text("name"), who.text("database")));
        let (db, mut asked) = asked::session(Dialect::Postgres);
        let back = who.text("back");
        // A status begins no transaction, so one that is open is the app's, which a rollback would undo.
        let release = if command == Command::Deploy { reylo_migrate::pg_release(back).to_vec() } else { vec![back.into()] };
        let unfinished = Unfinished(Some((client, release)));
        let run = async {
            // Dropped once the run is done, which ends the loop below.
            let mut db = db;
            match command {
                Command::Deploy => reylo_migrate::deploy_on_host(&mut db, &options).await,
                Command::Status => reylo_migrate::status_on_host(&mut db, &options).await,
            }
        };
        let answers = async {
            while let Some(ask) = asked.next().await {
                let answer = answered(client, &ask).await.map_err(failed);
                ask.answer(answer);
            }
        };
        let (run, ()) = future::join(run, answers).await;
        if run.is_ok() {
            unfinished.finished();
        }
        run.map_err(Error::of)
    }
}

/// A run that failed, or whose future was dropped, which may have left the client in a transaction, with
/// settings of the run's, and holding the lock: each is ended ahead of whatever the app sends next.
struct Unfinished<'a>(Option<(&'a Client, Vec<String>)>);

impl Unfinished<'_> {
    fn finished(mut self) {
        self.0 = None;
    }
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        let Some((client, release)) = &self.0 else { return };
        for sql in release {
            // The driver sends a statement whole the first time it is polled.
            let _ = client.batch_execute(sql).now_or_never();
        }
    }
}

/// Runs a statement of the run's.
async fn answered(client: &Client, ask: &Ask) -> Result<Vec<Row>, tokio_postgres::Error> {
    let Some(params) = &ask.params else { return rows(client, &ask.sql).await };
    let params: Vec<(&(dyn ToSql + Sync), Type)> = params.iter().map(|param| (param as &(dyn ToSql + Sync), Type::TEXT)).collect();
    client.execute_typed(&ask.sql, &params).await.map(|_| Vec::new())
}

/// The rows of the statements in `sql`, each value as the text the simple protocol sends it as.
async fn rows(client: &Client, sql: &str) -> Result<Vec<Row>, tokio_postgres::Error> {
    let messages = client.simple_query(sql).await?;
    Ok(messages
        .into_iter()
        .filter_map(|message| match message {
            SimpleQueryMessage::Row(row) => {
                let columns = row.columns().iter().map(|column| column.name().to_string()).collect();
                Some(Row::new(columns, (0..row.len()).map(|i| row.get(i).map(String::from)).collect()))
            }
            _ => None,
        })
        .collect())
}

fn failed(e: tokio_postgres::Error) -> reylo_migrate::Error {
    match e.as_db_error() {
        Some(d) => pg_failed(d.message(), d.detail(), d.hint(), d.code().code(), [d.constraint(), d.schema(), d.table(), d.column()]),
        None => reylo_migrate::Error { message: e.to_string(), code: None, fields: None },
    }
}
