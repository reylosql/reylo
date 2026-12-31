//! Lists on tiberius, for SQL Server.

use super::{Count, Dialect, Listed, Lists, List};
use crate::tds::{command, every, stream, Arg, Bound, Connection, Decode, Declared, Error, Result};
use futures_core::stream::BoxStream;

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
    pub async fn run<C>(&self, db: &mut C) -> Result<Vec<Row>>
    where
        C: Connection,
    {
        let (columns, decode) = self.read;
        every(db, command(self.sql(), self.arguments(rows).unwrap_or_default())?, columns, decode).await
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
    pub async fn run<C>(&self, db: &mut C) -> Result<u64>
    where
        C: Connection,
    {
        if let Some(why) = self.refused() {
            return Err(Error::Query(why));
        }
        let counted = every(db, command(self.sql(), self.arguments().unwrap_or_default())?, &["reylo_count"], |row, places| places.read::<i64>(row, 0)).await?;
        counted.first().map(|count| count.unsigned_abs()).ok_or(Error::RowNotFound)
    }
}
