//! `reylo::tiberius::migrate!()`: a run on a client the app connected, which it leaves open.

use super::{deployed, Command, Error, Status};
use futures_util::{future, FutureExt};
use reylo_migrate::commands::HostRun;
use reylo_migrate::db::{Answer, Db, Row, Session};
use reylo_migrate::Dialect;
use tiberius::Client;
use tokio::sync::{mpsc, oneshot};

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
        let who = rows(client, "select original_login() as name, db_name() as [database]").await.map_err(|e| Error::of(failed(e)))?;
        let who = who.first().ok_or_else(|| Error::new("reylo::tiberius::migrate!(): the server didn't say which database this is".into()))?;
        let options = self.0.options(format!("sqlserver://{}@/{}", who.text("name"), who.text("database")));
        let (asks, mut asked) = mpsc::channel::<Ask>(1);
        let run = async {
            // Dropped once the run is done, which ends the loop below.
            let mut db = Db::Host(Box::new(Asks(asks)));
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
            while let Some(ask) = asked.recv().await {
                let answer = ask.on(client).await.map_err(failed);
                let _ = ask.answer.send(answer);
            }
        };
        let (run, ()) = future::join(run, answers).await;
        run.map_err(Error::of)
    }
}

/// A statement of the run's, with where its answer goes. The engine's session is an owned value, where the
/// client is borrowed, so its statements reach the client through a channel the same future reads.
struct Ask {
    sql: String,
    params: Option<Vec<String>>,
    answer: oneshot::Sender<Result<Vec<Row>, reylo_migrate::Error>>,
}

impl Ask {
    async fn on<S: Stream>(&self, client: &mut Client<S>) -> tiberius::Result<Vec<Row>> {
        let Some(params) = &self.params else { return rows(client, &self.sql).await };
        let params: Vec<&dyn tiberius::ToSql> = params.iter().map(|param| param as &dyn tiberius::ToSql).collect();
        client.execute(self.sql.as_str(), &params).await.map(|_| Vec::new())
    }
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

/// The run's session, whose every statement is an [`Ask`].
struct Asks(mpsc::Sender<Ask>);

impl Asks {
    fn ask(&self, sql: &str, params: Option<&[&str]>) -> Answer<'_, Vec<Row>> {
        let (answer, answered) = oneshot::channel();
        let ask = Ask { sql: sql.into(), params: params.map(|params| params.iter().map(|param| param.to_string()).collect()), answer };
        Box::pin(async move {
            // What answers is polled beside the run, and outlives it.
            let _ = self.0.send(ask).await;
            answered.await.unwrap_or_else(|_| Err(reylo_migrate::Error { message: "the run's connection is gone".into(), code: None, fields: None }))
        })
    }
}

impl Session for Asks {
    fn dialect(&self) -> Dialect {
        Dialect::Sqlserver
    }
    fn rows<'a>(&'a mut self, sql: &'a str) -> Answer<'a, Vec<Row>> {
        self.ask(sql, None)
    }
    fn exec<'a>(&'a mut self, sql: &'a str) -> Answer<'a, ()> {
        Box::pin(self.ask(sql, None).map(|answer| answer.map(drop)))
    }
    fn exec_with<'a>(&'a mut self, sql: &'a str, params: &'a [&'a str]) -> Answer<'a, ()> {
        Box::pin(self.ask(sql, Some(params)).map(|answer| answer.map(drop)))
    }
}
