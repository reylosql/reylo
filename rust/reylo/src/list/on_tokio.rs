//! Lists on tokio-postgres, for Postgres.

use super::{Count, Dialect, Listed, Lists, List};
use crate::pg_binary::PgType;
use crate::tokio_pg::{many, stream, Arg, Column, Connection, Decode, Error, Result, Sent};
use futures_core::stream::BoxStream;
use tokio_postgres::GenericClient;

/// tokio-postgres, as a list names it.
pub struct TokioPostgres;

impl Lists for TokioPostgres {
    const DIALECT: Dialect = Dialect::Postgres;
    type Arguments<'q> = Vec<Arg<'static>>;
    type Read<Row> = (&'static [Column], Decode<Row>);
}

fn rows(to: &mut Vec<Arg<'static>>, rows: i64) -> std::result::Result<(), crate::BoxError> {
    to.push(Arg::new("rows", PgType::of(20), &rows).owned());
    Ok(())
}

impl<Params: Listed<TokioPostgres>, Row> List<TokioPostgres, Params, Row> {
    /// Runs the query on a `tokio_postgres::Client` or `Transaction`.
    pub async fn run<C>(&self, db: &C) -> Result<Vec<Row>>
    where
        C: GenericClient + Sync,
    {
        let (sql, (columns, decode)) = (self.sql(), self.read);
        many(db, Sent { sql: &sql, columns, args: self.arguments(rows).unwrap_or_default() }, decode).await
    }

    /// Runs the query and hands its rows on one at a time, as they arrive.
    pub fn stream<'e, C>(&self, db: &'e C) -> BoxStream<'e, Result<Row>>
    where
        Row: Send + 'e,
        C: GenericClient + Sync,
    {
        let (sql, (columns, decode)) = (self.sql(), self.read);
        let args = self.arguments(rows).unwrap_or_default();
        stream(async move { db.rows(Sent { sql: &sql, columns, args }).await }, columns, decode)
    }
}

impl<Params: Listed<TokioPostgres>> Count<TokioPostgres, Params> {
    /// Counts the rows, on a `tokio_postgres::Client` or `Transaction`.
    pub async fn run<C>(&self, db: &C) -> Result<u64>
    where
        C: GenericClient + Sync,
    {
        if let Some(why) = self.refused() {
            return Err(Error::Query(why));
        }
        const COLUMNS: &[Column] = &[Column { name: "reylo_count", ty: PgType::of(20), sql: "int8", array: false }];
        let sql = self.sql();
        let counted = many(db, Sent { sql: &sql, columns: COLUMNS, args: self.arguments().unwrap_or_default() }, |row, places| places.read::<i64>(row, 0)).await?;
        counted.first().map(|count| count.unsigned_abs()).ok_or(Error::RowNotFound)
    }
}
