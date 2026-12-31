//! Lists on sqlx, for Postgres, MySQL and SQLite.

use super::{Count, Dialect, Listed, Lists, List};
use crate::on_sqlx::Arguments;
use crate::sqlx::{self, Database, Executor, Row as _};
use crate::BoxError;
use futures_core::stream::BoxStream;
use std::future::Future;

macro_rules! on {
    ($feature:literal, $db:ident) => {
        #[cfg(feature = $feature)]
        const _: () = {
            use sqlx::$db;

            impl Lists for $db {
                const DIALECT: Dialect = Dialect::$db;
                type Arguments<'q> = Arguments<'q, $db>;
                type Read<Row> = fn(&<$db as Database>::Row) -> sqlx::Result<Row>;
            }

            fn rows(to: &mut Arguments<'_, $db>, rows: i64) -> Result<(), BoxError> {
                sqlx::Arguments::add(to, rows)
            }

            impl<Params: Listed<$db>, Row> List<$db, Params, Row> {
                /// Runs the query on a pool, a connection or a transaction.
                pub fn run<'e, E>(&self, db: E) -> impl Future<Output = sqlx::Result<Vec<Row>>> + use<'e, E, Params, Row>
                where
                    E: Executor<'e, Database = $db>,
                {
                    let (sql, arguments, read) = (self.sql(), self.arguments(rows), self.read);
                    async move {
                        let found = sqlx::query_with::<$db, _>(text!(sql), arguments.map_err(sqlx::Error::Encode)?).fetch_all(db).await?;
                        found.iter().map(read).collect()
                    }
                }

                /// Runs the query and hands its rows on one at a time, as they arrive.
                #[cfg(feature = "sqlx_0_9")]
                pub fn stream<'e, 'c: 'e, E>(&self, db: E) -> BoxStream<'e, sqlx::Result<Row>>
                where
                    Row: Send + 'e,
                    E: 'e + Executor<'c, Database = $db>,
                {
                    match self.arguments(rows) {
                        Ok(arguments) => crate::on_sqlx::rows(sqlx::query_with::<$db, _>(text!(self.sql()), arguments).fetch(db), self.read),
                        Err(why) => Box::pin(futures_util::stream::once(std::future::ready(Err(sqlx::Error::Encode(why))))),
                    }
                }

                /// Runs the query and hands its rows on one at a time, as they arrive.
                #[cfg(not(feature = "sqlx_0_9"))]
                pub fn stream<'e, 'c: 'e, E>(&'e self, db: E) -> BoxStream<'e, sqlx::Result<Row>>
                where
                    Row: Send + 'e,
                    E: 'e + Executor<'c, Database = $db>,
                {
                    match self.arguments(rows) {
                        Ok(arguments) => crate::on_sqlx::rows(sqlx::query_with::<$db, _>(self.text.get_or_init(|| self.sql()), arguments).fetch(db), self.read),
                        Err(why) => Box::pin(futures_util::stream::once(std::future::ready(Err(sqlx::Error::Encode(why))))),
                    }
                }
            }

            impl<Params: Listed<$db>> Count<$db, Params> {
                /// Counts the rows, on a pool, a connection or a transaction.
                pub fn run<'e, E>(&self, db: E) -> impl Future<Output = sqlx::Result<u64>> + use<'e, E, Params>
                where
                    E: Executor<'e, Database = $db>,
                {
                    let (refused, sql, arguments) = (self.refused(), self.sql(), self.arguments());
                    async move {
                        if let Some(why) = refused {
                            return Err(sqlx::Error::Configuration(why.into()));
                        }
                        let row = sqlx::query_with::<$db, _>(text!(sql), arguments.map_err(sqlx::Error::Encode)?).fetch_one(db).await?;
                        row.try_get::<i64, _>(0).map(i64::unsigned_abs)
                    }
                }
            }
        };
    };
}

/// A statement's text as `query_with` takes it: Reylo's own around the project's, checked as the crate compiled.
#[cfg(feature = "sqlx_0_9")]
macro_rules! text {
    ($sql:expr) => {
        sqlx::AssertSqlSafe($sql)
    };
}
#[cfg(not(feature = "sqlx_0_9"))]
macro_rules! text {
    ($sql:expr) => {
        &$sql
    };
}

on!("postgres", Postgres);
on!("mysql", MySql);
on!("sqlite", Sqlite);
