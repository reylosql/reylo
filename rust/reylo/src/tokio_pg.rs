//! Queries on tokio-postgres 0.7, for Postgres: plain scalars, arrays, JSON and enums.
//!
//! A query sends its statement, its parameters' types and their values in one message, the first time
//! its future is polled, and never prepares anything: so queries polled together (`tokio::join!`)
//! reach the server in the order they are first polled, in one round trip, and one placed between a
//! `begin` and a `commit` runs between them. A query that prepared its statement first would send its
//! values only once the server had answered, after the `commit`.
//!
//! Every parameter's type is known as the crate compiles. One whose id differs between databases, an
//! enum type's, is left to the server, which gives it the type the analysis read (`Type::UNKNOWN`, or
//! an array of it), so a parameter never needs a lookup. A column of such a type does: the driver
//! looks it up once per connection, after the statement has run.

use crate::{Enum, UnexpectedRow};
use futures_util::{Stream, TryFutureExt, TryStreamExt};
use std::fmt;
use std::future::Future;
use tokio_postgres::types::private::BytesMut;
use tokio_postgres::types::{to_sql_checked, Format, FromSql, IsNull, Kind, ToSql, Type};
use tokio_postgres::{GenericClient, Row, RowStream, Statement};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Why a query on tokio-postgres failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The driver's own error: the server's, the connection's, or a value that could not be read.
    Postgres(tokio_postgres::Error),
    /// The statement returned no row, where it returns one.
    RowNotFound,
    /// The statement returned a second row, where Reylo inferred at most one.
    UnexpectedRow(UnexpectedRow),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Postgres(e) => e.fmt(f),
            Error::RowNotFound => f.write_str("the statement returned no row, where it returns one"),
            Error::UnexpectedRow(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Postgres(e) => Some(e),
            Error::RowNotFound => None,
            Error::UnexpectedRow(e) => Some(e),
        }
    }
}

impl From<tokio_postgres::Error> for Error {
    fn from(e: tokio_postgres::Error) -> Self {
        Error::Postgres(e)
    }
}

/// A parameter's value, and the type it is declared as.
pub type Arg<'a> = (&'a (dyn ToSql + Sync), Type);

/// What a query runs on: a `tokio_postgres::Client` or `Transaction`, or one with a statement
/// prepared on it ([`Prepared`]). Each sends the query the first time its future is polled.
#[diagnostic::on_unimplemented(
    message = "a query on tokio-postgres doesn't run on `{Self}`",
    note = "pass a `&tokio_postgres::Client` or a `&tokio_postgres::Transaction`; a pool's client is dereferenced to one, as `&**client` for deadpool-postgres"
)]
pub trait Connection: Sync {
    #[doc(hidden)]
    fn rows(&self, sql: &'static str, args: Vec<Arg<'_>>) -> impl Future<Output = Result<RowStream, tokio_postgres::Error>> + Send;
    #[doc(hidden)]
    fn execute(&self, sql: &'static str, args: Vec<Arg<'_>>) -> impl Future<Output = Result<u64, tokio_postgres::Error>> + Send;
}

impl<C: GenericClient + Sync> Connection for C {
    fn rows(&self, sql: &'static str, args: Vec<Arg<'_>>) -> impl Future<Output = Result<RowStream, tokio_postgres::Error>> + Send {
        self.client().query_typed_raw(sql, args)
    }

    async fn execute(&self, sql: &'static str, args: Vec<Arg<'_>>) -> Result<u64, tokio_postgres::Error> {
        self.client().execute_typed(sql, &args).await
    }
}

/// A client or a transaction with this query's statement prepared on it, which spares the server
/// parsing and planning it again: `query.run(&Prepared::new(&client, &statement))`. The caller
/// prepares the statement, from the query's `SQL`, and keeps it: it holds on its own connection alone.
pub struct Prepared<'a, C> {
    client: &'a C,
    statement: &'a Statement,
}

impl<'a, C: GenericClient> Prepared<'a, C> {
    pub fn new(client: &'a C, statement: &'a Statement) -> Self {
        Prepared { client, statement }
    }
}

/// A value bound as the type Reylo declares for its parameter, on a statement that may name another:
/// a domain's, whose values the driver's encoders don't take.
#[derive(Debug)]
struct Declared<'a>(Arg<'a>);

impl ToSql for Declared<'_> {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, BoxError> {
        self.0 .0.to_sql_checked(&self.0 .1, out)
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn encode_format(&self, _: &Type) -> Format {
        self.0 .0.encode_format(&self.0 .1)
    }

    to_sql_checked!();
}

impl<C: GenericClient + Sync> Connection for Prepared<'_, C> {
    fn rows(&self, _: &'static str, args: Vec<Arg<'_>>) -> impl Future<Output = Result<RowStream, tokio_postgres::Error>> + Send {
        self.client.client().query_raw(self.statement, args.into_iter().map(Declared).collect::<Vec<_>>())
    }

    fn execute(&self, _: &'static str, args: Vec<Arg<'_>>) -> impl Future<Output = Result<u64, tokio_postgres::Error>> + Send {
        self.client.client().execute_raw(self.statement, args.into_iter().map(Declared).collect::<Vec<_>>())
    }
}

/// The statement's one row.
pub async fn exactly_one<C: Connection + ?Sized>(db: &C, sql: &'static str, args: Vec<Arg<'_>>) -> Result<Row, Error> {
    at_most_one(db, sql, args).await?.ok_or(Error::RowNotFound)
}

/// The statement's row if it returned one.
pub async fn at_most_one<C: Connection + ?Sized>(db: &C, sql: &'static str, args: Vec<Arg<'_>>) -> Result<Option<Row>, Error> {
    let mut rows = std::pin::pin!(db.rows(sql, args).await?);
    let Some(first) = rows.try_next().await? else { return Ok(None) };
    if rows.try_next().await?.is_some() {
        return Err(Error::UnexpectedRow(UnexpectedRow { sql }));
    }
    Ok(Some(first))
}

/// Every row the statement returned.
pub async fn many<C: Connection + ?Sized, T>(db: &C, sql: &'static str, args: Vec<Arg<'_>>, decode: fn(&Row) -> Result<T, Error>) -> Result<Vec<T>, Error> {
    let mut rows = std::pin::pin!(db.rows(sql, args).await?);
    let mut out = Vec::new();
    while let Some(row) = rows.try_next().await? {
        out.push(decode(&row)?);
    }
    Ok(out)
}

/// How many rows a statement that returns none wrote.
pub async fn affected<C: Connection + ?Sized>(db: &C, sql: &'static str, args: Vec<Arg<'_>>) -> Result<u64, Error> {
    Ok(db.execute(sql, args).await?)
}

/// The statement's rows, each decoded as it arrives.
pub fn stream<'e, T: Send + 'e>(rows: impl Future<Output = Result<RowStream, tokio_postgres::Error>> + Send + 'e, decode: fn(&Row) -> Result<T, Error>) -> futures_core::stream::BoxStream<'e, Result<T, Error>> {
    let rows = rows.try_flatten_stream().map_err(Error::Postgres);
    Box::pin(rows.and_then(move |row| std::future::ready(decode(&row)))) as std::pin::Pin<Box<dyn Stream<Item = _> + Send + 'e>>
}

/// A column's value, held to the type the server gave the column.
pub fn get<'r, T: FromSql<'r>>(row: &'r Row, index: usize) -> Result<T, Error> {
    Ok(row.try_get(index)?)
}

/// An array of a type whose id differs between databases, as a parameter's: the server takes the
/// element's type from the statement.
pub fn unknown_array() -> Type {
    Type::new("unknown".into(), 0, Kind::Array(Type::UNKNOWN), "pg_catalog".into())
}

/// A database enum's value, read from its label and bound as it: a Postgres enum type's, or one of a
/// list a `CHECK` or the statement names.
pub struct Label<T>(pub T);

impl<T: Enum> fmt::Debug for Label<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.0.label(), f)
    }
}

/// Whether values of `ty` are of the enum `T`: of its Postgres enum type, or text for a list.
fn holds<T: Enum>(ty: &Type) -> bool {
    if T::TYPE.is_empty() {
        return <&str as ToSql>::accepts(ty);
    }
    // As sqlx compares them: by the type's own name, which `TYPE` writes after its schema, in quotes
    // where Postgres needs them.
    let name = T::TYPE.strip_suffix('"').map_or_else(|| T::TYPE.rsplit('.').next().unwrap_or_default(), |quoted| quoted.rsplit_once(".\"").map_or("", |(_, name)| name));
    matches!(ty.kind(), Kind::Enum(_)) && (ty.name() == name || name.contains("\"\"") && ty.name() == name.replace("\"\"", "\""))
}

impl<'a, T: Enum> FromSql<'a> for Label<T> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, BoxError> {
        let label = std::str::from_utf8(raw)?;
        T::from_label(label).map(Label).ok_or_else(|| format!("{label:?} is no value of the enum Reylo inferred for the column ({})", T::LABELS.join(", ")).into())
    }

    fn accepts(ty: &Type) -> bool {
        holds::<T>(ty)
    }
}

impl<T: Enum> ToSql for Label<T> {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, BoxError> {
        out.extend_from_slice(self.0.label().as_bytes());
        Ok(IsNull::No)
    }

    fn accepts(ty: &Type) -> bool {
        *ty == Type::UNKNOWN || holds::<T>(ty)
    }

    to_sql_checked!();
}

/// An array whose element may be a domain, which the server names by the domain's own type and the
/// driver's decoders do not see through.
pub struct Array<T>(pub Vec<T>);

/// `ty`, or the type a domain is over.
fn base(mut ty: &Type) -> &Type {
    while let Kind::Domain(over) = ty.kind() {
        ty = over;
    }
    ty
}

impl<'a, T: FromSql<'a>> FromSql<'a> for Array<T> {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, BoxError> {
        match ty.kind() {
            Kind::Array(element) if matches!(element.kind(), Kind::Domain(_)) => Vec::from_sql(&Type::new(ty.name().into(), ty.oid(), Kind::Array(base(element).clone()), ty.schema().into()), raw).map(Array),
            _ => Vec::from_sql(ty, raw).map(Array),
        }
    }

    fn accepts(ty: &Type) -> bool {
        matches!(ty.kind(), Kind::Array(element) if T::accepts(base(element)))
    }
}

/// A JSON value bound by reference, as whatever serde writes for it.
pub struct JsonArg<'a, T>(pub &'a T);

impl<T> fmt::Debug for JsonArg<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }
}

impl<T: serde::Serialize> ToSql for JsonArg<'_, T> {
    fn to_sql(&self, ty: &Type, out: &mut BytesMut) -> Result<IsNull, BoxError> {
        if *ty == Type::JSONB {
            // The version of jsonb's binary form.
            out.extend_from_slice(&[1]);
        }
        out.extend_from_slice(&serde_json::to_vec(self.0)?);
        Ok(IsNull::No)
    }

    fn accepts(ty: &Type) -> bool {
        matches!(*ty, Type::JSON | Type::JSONB)
    }

    to_sql_checked!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Debug)]
    struct Kinds;
    impl Enum for Kinds {
        type Id = crate::EnumId<0>;
        const TYPE: &'static str = "public.\"ResourceKind\"";
        const LABELS: &'static [&'static str] = &["BOOK"];
        fn label(self) -> &'static str {
            "BOOK"
        }
        fn from_label(label: &str) -> Option<Self> {
            (label == "BOOK").then_some(Kinds)
        }
    }

    #[test]
    fn an_enum_is_read_from_its_own_type_alone() {
        let named = |name: &str, kind| Type::new(name.into(), 20000, kind, "public".into());
        assert!(<Label<Kinds> as FromSql>::accepts(&named("ResourceKind", Kind::Enum(vec!["BOOK".into()]))));
        assert!(!<Label<Kinds> as FromSql>::accepts(&named("Other", Kind::Enum(vec!["BOOK".into()]))));
        assert!(!<Label<Kinds> as FromSql>::accepts(&Type::TEXT));
        assert!(<Label<Kinds> as ToSql>::accepts(&Type::UNKNOWN));
        assert!(<Vec<Label<Kinds>> as ToSql>::accepts(&unknown_array()));
    }

    #[test]
    fn an_array_of_a_domain_is_read_as_its_base() {
        let domain = Type::new("email".into(), 20001, Kind::Domain(Type::TEXT), "public".into());
        let array = Type::new("_email".into(), 20002, Kind::Array(domain), "public".into());
        assert!(<Array<String> as FromSql>::accepts(&array));
        assert!(!<Array<i32> as FromSql>::accepts(&array));
    }
}
