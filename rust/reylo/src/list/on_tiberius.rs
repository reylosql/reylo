//! Lists on tiberius, for SQL Server.

use super::{Count, Dialect, Listed, Lists, List};
use crate::tds::{command, every, stream, Arg, Bound, Connection, Decode, Declared, Error, Result};
use futures_core::stream::BoxStream;
use std::future::Future;

/// tiberius, as a list names it.
pub struct Tiberius;

impl Lists for Tiberius {
    const DIALECT: Dialect = Dialect::SqlServer;
    type Arguments<'q> = Vec<Bound>;
    type Read<Row> = (&'static [&'static str], Decode<Row>);
}

fn rows(to: &mut Vec<Bound>, rows: i64) -> std::result::Result<(), crate::BoxError> {
    to.push(Arg::new("rows", Declared::As("bigint"), &rows).owned());
    Ok(())
}

impl<Params: Listed<Tiberius>, Row> List<Tiberius, Params, Row> {
    /// Runs the query on a `tiberius::Client`.
    pub fn run<'e, C>(&self, db: &'e mut C) -> impl Future<Output = Result<Vec<Row>>> + use<'e, C, Params, Row>
    where
        C: Connection,
    {
        let (columns, decode) = self.read;
        let command = command(self.sql(), self.arguments(rows).unwrap_or_default());
        async move { every(db, command?, columns, decode).await }
    }

    /// Runs the query and hands its rows on one at a time, as they arrive.
    pub fn stream<'e, C>(&self, db: &'e mut C) -> BoxStream<'e, Result<Row>>
    where
        Row: Send + 'e,
        C: Connection,
    {
        let (columns, decode) = self.read;
        stream(db, command(self.sql(), self.arguments(rows).unwrap_or_default()), columns, decode)
    }
}

impl<Params: Listed<Tiberius>> Count<Tiberius, Params> {
    /// Counts the rows, on a `tiberius::Client`.
    pub fn run<'e, C>(&self, db: &'e mut C) -> impl Future<Output = Result<u64>> + use<'e, C, Params>
    where
        C: Connection,
    {
        let (refused, command) = (self.refused(), command(self.sql(), self.arguments().unwrap_or_default()));
        async move {
            if let Some(why) = refused {
                return Err(Error::Query(why));
            }
            let counted = every(db, command?, &["reylo_count"], |row, places| places.read::<i64>(row, 0)).await?;
            counted.first().map(|count| count.unsigned_abs()).ok_or(Error::RowNotFound)
        }
    }
}
