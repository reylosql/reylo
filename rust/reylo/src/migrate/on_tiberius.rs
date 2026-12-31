//! `reylo::tiberius::migrate!()`: a run on a client the app connected, which it leaves open.

use super::{deployed, Command, Error, Status};
use futures_util::future;
use reylo_migrate::asked::{self, Ask};
use reylo_migrate::commands::HostRun;
use reylo_migrate::db::Row;
use reylo_migrate::Dialect;
use tiberius::Client;

/// The project's migrations, its lock and its `schema.sql`, as `reylo::tiberius::migrate!()` compiled them
/// into the crate.
#[derive(Clone, Copy, Debug)]
pub struct Migrator(super::Migrator);

/// What a client is connected over.
pub trait Stream: futures_util::io::AsyncRead + futures_util::io::AsyncWrite + Unpin + Send {}
impl<S: futures_util::io::AsyncRead + futures_util::io::AsyncWrite + Unpin + Send> Stream for S {}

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
    /// once run each migration once. The lock is the session's, and so is a migration's transaction: close a
    /// client whose run was dropped before it finished. A migration's own `set` stays on the client, as any
    /// statement's would.
    pub async fn run<S: Stream>(&self, client: &mut Client<S>) -> Result<Vec<String>, Error> {
        self.on(client, Command::Deploy).await.and_then(deployed)
    }

    /// Runs `reylo migrate status` on the client's database: each migration with whether it ran, and what
    /// the command checks beside them. It changes nothing and takes no lock.
    pub async fn status<S: Stream>(&self, client: &mut Client<S>) -> Result<Status, Error> {
        self.on(client, Command::Status).await.map(Status::of)
    }

    async fn on<S: Stream>(&self, client: &mut Client<S>, command: Command) -> Result<HostRun, Error> {
        let who = rows(client, "select original_login() as name, db_name() as [database], @@trancount as opened, @@options & 2 as implicit, @@lock_timeout as waits").await.map_err(|e| Error::of(failed(e)))?;
        let who = who.first().ok_or_else(|| Error::new("reylo::tiberius::migrate!(): the server didn't say which database this is".into()))?;
        // A transaction the app began, or that a statement of the run's would: a migration's own rolls back with it.
        if command == Command::Deploy && who.text("opened") != "0" {
            return Err(Error::new("reylo::tiberius::migrate!(): the client is in a transaction, which a run would roll back: end it first, or pass another client".into()));
        }
        if command == Command::Deploy && who.text("implicit") != "0" {
            return Err(Error::new("reylo::tiberius::migrate!(): the client has implicit_transactions on, where every statement of a run begins a transaction: turn it off first, or pass another client".into()));
        }
        let options = self.0.options(format!("sqlserver://{}@/{}", who.text("name"), who.text("database")));
        let (db, mut asked) = asked::session(Dialect::Sqlserver);
        let run = async {
            // Dropped once the run is done, which ends the loop below.
            let mut db = db;
            let run = match command {
                Command::Deploy => reylo_migrate::deploy_on_host(&mut db, &options).await,
                Command::Status => reylo_migrate::status_on_host(&mut db, &options).await,
            };
            if run.is_err() && command == Command::Deploy {
                // One that failed may have left the client in a transaction, holding the lock.
                let _ = reylo_migrate::release_on_host(&mut db).await;
            }
            run
        };
        let answers = async {
            while let Some(ask) = asked.next().await {
                let answer = answered(client, &ask).await.map_err(failed);
                ask.answer(answer);
            }
        };
        let (run, ()) = future::join(run, answers).await;
        // The run waits for a lock as long as its own.
        let _ = rows(client, &format!("set lock_timeout {}", who.text("waits"))).await;
        run.map_err(Error::of)
    }
}

/// Runs a statement of the run's.
async fn answered<S: Stream>(client: &mut Client<S>, ask: &Ask) -> tiberius::Result<Vec<Row>> {
    let Some(params) = &ask.params else { return rows(client, &ask.sql).await };
    let params: Vec<&dyn tiberius::ToSql> = params.iter().map(|param| param as &dyn tiberius::ToSql).collect();
    client.execute(ask.sql.as_str(), &params).await.map(|_| Vec::new())
}

/// The rows of every result set of a batch, each value as text.
async fn rows<S: Stream>(client: &mut Client<S>, sql: &str) -> tiberius::Result<Vec<Row>> {
    let results = client.simple_query(sql).await?.into_results().await?;
    let row = |row: tiberius::Row| {
        let columns = row.columns().iter().map(|column| column.name().to_string()).collect();
        let types: Vec<_> = row.columns().iter().map(|column| column.column_type()).collect();
        Row::new(columns, row.into_iter().zip(types).map(|(value, ty)| crate::tds::text(ty, &value)).collect())
    };
    Ok(results.into_iter().flatten().map(row).collect())
}

/// The server's error as the run reads it, by its number.
fn failed(e: tiberius::error::Error) -> reylo_migrate::Error {
    match &e {
        tiberius::error::Error::Server(token) => reylo_migrate::Error { message: token.message().to_string(), code: Some(token.code().to_string()), fields: None },
        _ => reylo_migrate::Error { message: e.to_string(), code: None, fields: None },
    }
}
