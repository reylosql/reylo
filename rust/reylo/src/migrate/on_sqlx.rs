//! `reylo::migrate!()` on sqlx: a run on one connection of the app's pool.

// With no database's feature on, there is no connection to run a session on.
#![cfg_attr(not(any(feature = "postgres", feature = "mysql", feature = "sqlite")), allow(dead_code, unused_macros, unused_imports))]

use super::{Command, Error, Migrator};
use crate::sqlx;
use reylo_migrate::commands::HostRun;
use reylo_migrate::db::{Answer, Db, Row, Session};
use reylo_migrate::Dialect;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub(super) async fn on<DB: Database>(migrator: &Migrator, pool: &sqlx::Pool<DB>, command: Command) -> Result<HostRun, Error> {
    let options = migrator.options(DB::url(&*pool.connect_options()));
    // A run holds a session, which a transaction pooler shares out: its lock would stay on
    // whichever session the pooler gave it, and stop the next run.
    if let Some(refusal) = DB::transaction_pooler(&*pool.connect_options()) {
        return Err(Error::new(format!("reylo::migrate!(): {refusal}")));
    }
    let mut conn = pool.acquire().await.map_err(|e| Error::new(format!("reylo::migrate!() could not take a connection from the pool: {e}")))?;
    if command == Command::Deploy && DB::DIALECT != Dialect::Sqlite {
        conn.close_on_drop();
    }
    // A MySQL run changes its session's settings (`keep`, and the quoting the catalog reads views
    // with), so its connection goes back to the pool only once they are restored: a run cut
    // short, or one whose restore failed, closes it. A SQLite connection is never closed so, since
    // closing a pool's last one would drop an in-memory database.
    let mysql = DB::DIALECT == Dialect::Mysql;
    let restored = Arc::new(AtomicBool::new(!mysql));
    let mut db = Db::Host(DB::session(conn, restored.clone()));
    let kept = reylo_migrate::db::keep_session(&mut db).await.map_err(Error::of)?;
    let run = match command {
        Command::Deploy => reylo_migrate::deploy_on_host(&mut db, &options).await,
        Command::Status => reylo_migrate::status_on_host(&mut db, &options).await,
    };
    let back = reylo_migrate::db::restore_session(&mut db, kept).await;
    restored.store(back.is_ok() || !mysql, Ordering::Relaxed);
    let run = run.map_err(Error::of)?;
    back.map_err(Error::of)?;
    Ok(run)
}

/// A database `reylo::migrate!()` runs on: Postgres, MySQL or SQLite, as `reylo`'s features of the
/// same names turn them on.
pub trait Database: sqlx::Database + private::Hosted {}

impl<DB: sqlx::Database + private::Hosted> Database for DB {}

mod private {
    use super::*;

    pub trait Hosted: sqlx::Database + Sized {
        const DIALECT: Dialect;
        /// The database's URL as a message shows it, with no password; for SQLite, the path the run
        /// lock is named after.
        fn url(options: &<Self::Connection as sqlx::Connection>::Options) -> String;
        /// Why a run can't go through the endpoint these options connect to, read from their host and port.
        fn transaction_pooler(_options: &<Self::Connection as sqlx::Connection>::Options) -> Option<String> {
            None
        }
        /// The connection, as the migrations' code runs statements on it.
        fn session(conn: sqlx::pool::PoolConnection<Self>, restored: Arc<AtomicBool>) -> Box<dyn Session>;
    }
}

/// One connection of the pool's, as the migrations' code runs statements on it: each as written,
/// every value as text, as `reylo migrate` reads them through its own clients. It goes back to the
/// pool only where its flag says the run restored its session's settings.
struct Pooled<DB: sqlx::Database>(sqlx::pool::PoolConnection<DB>, Arc<AtomicBool>);

impl<DB: sqlx::Database> Drop for Pooled<DB> {
    fn drop(&mut self) {
        if !self.1.load(Ordering::Relaxed) {
            self.0.close_on_drop();
        }
    }
}

/// A statement for sqlx, which on 0.9 takes a string it is told is safe to send: each of these is
/// the migrations' code's own or a migration's text, run as written.
#[cfg(feature = "sqlx_0_9")]
fn text(sql: &str) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(sql.to_owned())
}
#[cfg(not(feature = "sqlx_0_9"))]
fn text(sql: &str) -> &str {
    sql
}

/// The server's code for `e`: a SQLSTATE, MySQL's error number, which sqlx's `code` gives the
/// SQLSTATE of instead, `HY000` for most, or SQLite's code, `SQLITE_BUSY` for busy.
fn code_of(e: &sqlx::Error) -> Option<String> {
    let sqlx::Error::Database(d) = e else { return None };
    #[cfg(feature = "mysql")]
    if let Some(mysql) = d.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>() {
        return Some(mysql.number().to_string());
    }
    // SQLite's busy, its primary code 5 under any extended one, which the run waits on as on a lock.
    #[cfg(feature = "sqlite")]
    if d.try_downcast_ref::<sqlx::sqlite::SqliteError>().is_some() {
        return d.code().map(|c| if c.parse::<i32>().is_ok_and(|n| n & 0xff == 5) { "SQLITE_BUSY".into() } else { c.into_owned() });
    }
    d.code().map(|c| c.into_owned())
}

/// The database's error, as the run reads it: its message, and its code, by which the run tells a lock
/// waited for from another failure.
fn failed(e: sqlx::Error) -> reylo_migrate::Error {
    let code = code_of(&e);
    let sqlx::Error::Database(d) = e else { return reylo_migrate::Error { message: e.to_string(), code, fields: None } };
    #[cfg(feature = "postgres")]
    if let Some(p) = d.try_downcast_ref::<sqlx::postgres::PgDatabaseError>() {
        return super::pg_failed(p.message(), p.detail(), p.hint(), p.code(), [p.constraint(), p.schema(), p.table(), p.column()]);
    }
    reylo_migrate::Error { message: d.message().to_string(), code, fields: None }
}

/// A row with each of its values as `value` reads the one at an index.
fn row_of<R: sqlx::Row>(row: &R, value: impl Fn(&R, usize) -> sqlx::Result<Option<String>>) -> Result<Row, reylo_migrate::Error> {
    use sqlx::Column;
    let columns = row.columns().iter().map(|c| c.name().to_string()).collect();
    let values = (0..row.len()).map(|i| value(row, i)).collect::<sqlx::Result<_>>().map_err(failed)?;
    Ok(Row::new(columns, values))
}

/// The session's three calls, the same on each database but for how a row's values read. Each goes
/// through `Executor`'s methods, whose futures are boxed: sqlx 0.8's own `fetch_all` and `execute`
/// on a query are `async fn`s over the executor's lifetime, which a `Send` future can't hold.
macro_rules! session {
    ($db:ty, $dialect:expr, $value:expr) => {
        impl Session for Pooled<$db> {
            fn dialect(&self) -> Dialect {
                $dialect
            }
            fn rows<'a>(&'a mut self, sql: &'a str) -> Answer<'a, Vec<Row>> {
                Box::pin(async move {
                    let rows = sqlx::Executor::fetch_all(&mut *self.0, sqlx::raw_sql(text(sql))).await.map_err(failed)?;
                    rows.iter().map(|row| row_of(row, $value)).collect()
                })
            }
            fn exec<'a>(&'a mut self, sql: &'a str) -> Answer<'a, ()> {
                Box::pin(async move {
                    sqlx::Executor::execute(&mut *self.0, sqlx::raw_sql(text(sql))).await.map(drop).map_err(failed)
                })
            }
            fn exec_with<'a>(&'a mut self, sql: &'a str, params: &'a [&'a str]) -> Answer<'a, ()> {
                Box::pin(async move {
                    let mut query = sqlx::query(text(sql));
                    for param in params {
                        query = query.bind(param.to_string());
                    }
                    sqlx::Executor::execute(&mut *self.0, query).await.map(drop).map_err(failed)
                })
            }
        }
    };
}

// Postgres's simple protocol sends every value as text, a boolean as `t` or `f`.
#[cfg(feature = "postgres")]
session!(sqlx::Postgres, Dialect::Postgres, |row: &sqlx::postgres::PgRow, i| sqlx::Row::try_get_unchecked::<Option<String>, _>(row, i));

#[cfg(feature = "postgres")]
impl private::Hosted for sqlx::Postgres {
    const DIALECT: Dialect = Dialect::Postgres;
    fn url(o: &sqlx::postgres::PgConnectOptions) -> String {
        format!("postgres://{}@{}:{}/{}", o.get_username(), o.get_host(), o.get_port(), o.get_database().unwrap_or_default())
    }
    fn transaction_pooler(o: &sqlx::postgres::PgConnectOptions) -> Option<String> {
        let shown = format!("postgres://{}:{}", o.get_host(), o.get_port());
        reylo_migrate::db::transaction_pooler_at(o.get_host(), Some(o.get_port()), &shown, "")
    }
    fn session(conn: sqlx::pool::PoolConnection<sqlx::Postgres>, restored: Arc<AtomicBool>) -> Box<dyn Session> {
        Box::new(Pooled(conn, restored))
    }
}

// MySQL's text protocol sends every value as bytes, read as UTF-8 as mysql_async's are.
#[cfg(feature = "mysql")]
session!(sqlx::MySql, Dialect::Mysql, |row: &sqlx::mysql::MySqlRow, i| {
    Ok(sqlx::Row::try_get_unchecked::<Option<Vec<u8>>, _>(row, i)?.map(|b| String::from_utf8_lossy(&b).into_owned()))
});

#[cfg(feature = "mysql")]
impl private::Hosted for sqlx::MySql {
    const DIALECT: Dialect = Dialect::Mysql;
    fn url(o: &sqlx::mysql::MySqlConnectOptions) -> String {
        format!("mysql://{}@{}:{}/{}", o.get_username(), o.get_host(), o.get_port(), o.get_database().unwrap_or_default())
    }
    fn session(conn: sqlx::pool::PoolConnection<sqlx::MySql>, restored: Arc<AtomicBool>) -> Box<dyn Session> {
        Box::new(Pooled(conn, restored))
    }
}

// SQLite's values by their own type, each written as rusqlite's are, so that the schema's
// fingerprint a deploy stores is the one the command line reads.
#[cfg(feature = "sqlite")]
session!(sqlx::Sqlite, Dialect::Sqlite, |row: &sqlx::sqlite::SqliteRow, i| {
    use sqlx::{TypeInfo, ValueRef};
    let value = sqlx::Row::try_get_raw(row, i)?;
    if value.is_null() {
        return Ok(None);
    }
    let kind = value.type_info().name().to_string();
    Ok(Some(match kind.as_str() {
        "INTEGER" => sqlx::Row::try_get_unchecked::<i64, _>(row, i)?.to_string(),
        "REAL" => sqlx::Row::try_get_unchecked::<f64, _>(row, i)?.to_string(),
        "BLOB" => reylo_migrate::db::binary_text(&sqlx::Row::try_get_unchecked::<Vec<u8>, _>(row, i)?),
        _ => String::from_utf8_lossy(&sqlx::Row::try_get_unchecked::<Vec<u8>, _>(row, i)?).into_owned(),
    }))
});

#[cfg(feature = "sqlite")]
impl private::Hosted for sqlx::Sqlite {
    const DIALECT: Dialect = Dialect::Sqlite;
    fn url(o: &sqlx::sqlite::SqliteConnectOptions) -> String {
        format!("sqlite:{}", o.get_filename().to_string_lossy().replace('%', "%25").replace('?', "%3F").replace('#', "%23"))
    }
    fn session(conn: sqlx::pool::PoolConnection<sqlx::Sqlite>, restored: Arc<AtomicBool>) -> Box<dyn Session> {
        Box::new(Pooled(conn, restored))
    }
}
