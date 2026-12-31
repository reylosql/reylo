//! Lists on the `clickhouse` crate, for ClickHouse. A statement names its own parameters there, so those of its
//! clauses and its page are named by their places, `{reylo_3:Type}`.

use super::{Count, Dialect, Listed, Lists, List};
use crate::ch::{many, stream, Arg, ChRead, Decode, Error, Field, Members, Read, Result, Sent};
use ::clickhouse::Client;
use futures_core::stream::BoxStream;
use std::future::Future;

/// The `clickhouse` crate, as a list names it.
pub struct ClickHouse;

impl Lists for ClickHouse {
    const DIALECT: Dialect = Dialect::ClickHouse;
    type Arguments<'q> = Vec<Arg>;
    type Read<Row> = (&'static [Field], Decode<Row>);
}

fn rows(to: &mut Vec<Arg>, rows: i64) -> std::result::Result<(), crate::BoxError> {
    to.push(Arg::new("rows", "UInt64", &rows.unsigned_abs()));
    Ok(())
}

/// The statement, those of its `args` past its own `values` named by their places.
fn sent(sql: String, args: Vec<Arg>, values: usize) -> Sent {
    let args = args.into_iter().enumerate().map(|(i, arg)| if i < values { arg } else { arg.numbered(i + 1) }).collect();
    Sent { sql: sql.into(), args }
}

impl<Params: Listed<ClickHouse>, Row> List<ClickHouse, Params, Row> {
    /// Runs the query on a `clickhouse::Client`.
    pub fn run<'e>(&self, db: &'e Client) -> impl Future<Output = Result<Vec<Row>>> + use<'e, Params, Row> {
        let (fields, decode) = self.read;
        let sent = sent(self.sql(), self.arguments(rows).unwrap_or_default(), Params::STATEMENT.values);
        async move { many(db, sent, fields, decode).await }
    }

    /// Runs the query and hands its rows on one at a time, as they arrive.
    pub fn stream(&self, db: &Client) -> BoxStream<'static, Result<Row>>
    where
        Row: Send + 'static,
    {
        let (fields, decode) = self.read;
        stream(db, sent(self.sql(), self.arguments(rows).unwrap_or_default(), Params::STATEMENT.values), fields, decode)
    }
}

impl<Params: Listed<ClickHouse>> Count<ClickHouse, Params> {
    /// Counts the rows, on a `clickhouse::Client`.
    pub fn run<'e>(&self, db: &'e Client) -> impl Future<Output = Result<u64>> + use<'e, Params> {
        const FIELDS: &[Field] = &[("reylo_count", <u64 as ChRead>::takes)];
        fn count(row: &mut Members<'_, '_, '_>) -> Read<u64> {
            let mut held = None;
            while let Some(place) = row.next() {
                match place {
                    0 => held = row.value()?,
                    _ => row.pass()?,
                }
            }
            row.held(held, 0)
        }
        let (refused, sent) = (self.refused(), sent(self.sql(), self.arguments().unwrap_or_default(), Params::STATEMENT.values));
        async move {
            if let Some(why) = refused {
                return Err(Error::Query(why));
            }
            let counted = many(db, sent, FIELDS, count).await?;
            counted.first().copied().ok_or(Error::RowNotFound)
        }
    }
}
