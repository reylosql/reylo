//! Queries on tokio-postgres 0.7, for Postgres. The driver carries each value as bytes, which reylo's own
//! codecs read and write ([`crate::pg_binary`]), so a query's values are the same whichever driver runs it.
//!
//! A query sends its statement, its parameters' types and their values in one message, the first time its
//! future is polled, and prepares nothing: so queries polled together (`tokio::join!`) reach the server in
//! the order they are first polled, in one round trip. One that returns a column of a type only its
//! database knows, as an enum, is prepared first, a round trip more: the driver looks the type up once the
//! rows are on their way, and never returns where they outgrow its buffers
//! (rust-postgres/rust-postgres#1420).

use crate::pg_binary::{PgBinary, PgType, PgWrite};
use crate::row_order::{same_form, Live, PgFields};
use crate::{BoxError, UnexpectedRow};
use futures_util::{StreamExt, TryFutureExt, TryStreamExt};
use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use tokio_postgres::types::private::BytesMut;
use tokio_postgres::types::{FromSql, IsNull, Kind, ToSql, Type};
use tokio_postgres::{GenericClient, Row, RowStream, Statement};

/// Why a query on tokio-postgres failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The driver's own error: the server's, the connection's, or a parameter's that can't be written.
    Postgres(tokio_postgres::Error),
    /// The statement returned no row, where it returns one.
    RowNotFound,
    /// The statement returned a second row, where Reylo inferred at most one.
    UnexpectedRow(UnexpectedRow),
    /// A column that can't be read: its value has no Rust value of the field's type, or this database's
    /// column isn't the one the query was typed with.
    #[non_exhaustive]
    Column { name: String, source: BoxError },
    /// A query that can't run as it was built, as a count of a page.
    Query(&'static str),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // The driver says `db error` or `error serializing parameter 0` alone, and why in its source.
            Error::Postgres(e) => match (e.as_db_error(), std::error::Error::source(e)) {
                (Some(db), _) => db.fmt(f),
                (None, Some(why)) => write!(f, "{e}: {why}"),
                (None, None) => e.fmt(f),
            },
            Error::RowNotFound => f.write_str("the statement returned no row, where it returns one"),
            Error::UnexpectedRow(e) => e.fmt(f),
            Error::Column { name, source } => write!(f, "column {name}: {source}"),
            Error::Query(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Postgres(e) => Some(e),
            Error::RowNotFound | Error::Query(_) => None,
            Error::UnexpectedRow(e) => Some(e),
            Error::Column { source, .. } => Some(&**source),
        }
    }
}

impl From<tokio_postgres::Error> for Error {
    fn from(e: tokio_postgres::Error) -> Self {
        Error::Postgres(e)
    }
}

fn column(name: &str, source: impl Into<BoxError>) -> Error {
    Error::Column { name: name.into(), source: source.into() }
}

/// A statement as it is sent.
#[doc(hidden)]
pub struct Sent<'s, 'a> {
    pub sql: &'s str,
    pub columns: &'static [Column],
    pub args: Vec<Arg<'a>>,
}

impl Sent<'_, '_> {
    /// Whether the driver has a type to look up before the rows come.
    fn looks_up(&self) -> bool {
        self.columns.iter().any(|column| Type::from_oid(column.ty.id).is_none())
    }

    fn types(&self) -> Vec<Type> {
        self.args.iter().map(Arg::declared).collect()
    }
}

/// What a query runs on: a `tokio_postgres::Client` or `Transaction`, or one with the query's statement
/// prepared on it ([`Prepared`]).
#[diagnostic::on_unimplemented(
    message = "a query on tokio-postgres doesn't run on `{Self}`",
    note = "pass a `&tokio_postgres::Client` or a `&tokio_postgres::Transaction`; a pool's client is dereferenced to one, as `&**client` for deadpool-postgres",
    note = "to run the query on sqlx, name it: `reylo::sqlx::query!` or `#[reylo::sqlx::sql]`"
)]
pub trait Connection: Sync {
    #[doc(hidden)]
    fn rows(&self, sent: Sent<'_, '_>) -> impl Future<Output = std::result::Result<RowStream, tokio_postgres::Error>> + Send;
    #[doc(hidden)]
    fn execute(&self, sent: Sent<'_, '_>) -> impl Future<Output = std::result::Result<u64, tokio_postgres::Error>> + Send;
}

impl<C: GenericClient + Sync> Connection for C {
    async fn rows(&self, sent: Sent<'_, '_>) -> std::result::Result<RowStream, tokio_postgres::Error> {
        let client = self.client();
        if sent.looks_up() {
            let statement = client.prepare_typed(sent.sql, &sent.types()).await?;
            return client.query_raw(&statement, sent.args).await;
        }
        client.query_typed_raw(sent.sql, sent.args.into_iter().map(|arg| { let ty = arg.declared(); (arg, ty) })).await
    }

    async fn execute(&self, sent: Sent<'_, '_>) -> std::result::Result<u64, tokio_postgres::Error> {
        let client = self.client();
        if sent.looks_up() {
            let statement = client.prepare_typed(sent.sql, &sent.types()).await?;
            return client.execute_raw(&statement, sent.args).await;
        }
        let types = sent.types();
        let args: Vec<(&(dyn ToSql + Sync), Type)> = sent.args.iter().map(|arg| arg as &(dyn ToSql + Sync)).zip(types).collect();
        client.execute_typed(sent.sql, &args).await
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

impl<C: GenericClient + Sync> Connection for Prepared<'_, C> {
    async fn rows(&self, sent: Sent<'_, '_>) -> std::result::Result<RowStream, tokio_postgres::Error> {
        self.client.client().query_raw(self.statement, sent.args).await
    }

    async fn execute(&self, sent: Sent<'_, '_>) -> std::result::Result<u64, tokio_postgres::Error> {
        self.client.client().execute_raw(self.statement, sent.args).await
    }
}

/// A parameter: its value, and the type it is written as.
#[doc(hidden)]
pub struct Arg<'a> {
    name: &'static str,
    ty: PgType,
    value: Value<'a>,
}

enum Value<'a> {
    Held(&'a (dyn PgWrite + Sync)),
    /// Its bytes, none for NULL, or why it has none.
    Written(std::result::Result<Option<Vec<u8>>, BoxError>),
}

impl<'a> Arg<'a> {
    pub fn new(name: &'static str, ty: PgType, value: &'a (dyn PgWrite + Sync)) -> Self {
        Arg { name, ty, value: Value::Held(value) }
    }

    /// The parameter with its value written, which borrows nothing.
    pub fn owned(self) -> Arg<'static> {
        let value = match self.value {
            Value::Held(value) if value.is_null() => Ok(None),
            Value::Held(value) => written(self.ty, value).map(Some),
            Value::Written(value) => value,
        };
        Arg { name: self.name, ty: self.ty, value: Value::Written(value) }
    }

    /// The type the statement declares it as: none for one only its database knows, which the server infers.
    fn declared(&self) -> Type {
        Type::from_oid(self.ty.id).unwrap_or_else(|| Type::new(String::new(), 0, Kind::Simple, String::new()))
    }

    /// The value's bytes, none for NULL, for the `found` type the statement takes.
    fn write(&self, found: &Type) -> std::result::Result<Option<Cow<'_, [u8]>>, BoxError> {
        if matches!(&self.value, Value::Written(Ok(None))) || matches!(self.value, Value::Held(value) if value.is_null()) {
            return Ok(None);
        }
        // A statement the caller prepared may be another's, or typed on another schema.
        if self.ty.id != 0 && !same_form(base(found).oid(), self.ty.id) {
            return Err(format!("the statement takes a {found}, and the query was typed with another type: prepare it from the query's own SQL").into());
        }
        match &self.value {
            Value::Held(value) => written(self.ty, *value).map(|bytes| Some(bytes.into())),
            Value::Written(Ok(bytes)) => Ok(bytes.as_deref().map(Into::into)),
            Value::Written(Err(why)) => Err(why.to_string().into()),
        }
    }
}

fn written(ty: PgType, value: &(dyn PgWrite + Sync)) -> std::result::Result<Vec<u8>, BoxError> {
    let mut bytes = Vec::new();
    value.write_pg(ty, &mut bytes)?;
    Ok(bytes)
}

impl fmt::Debug for Arg<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

impl ToSql for Arg<'_> {
    fn to_sql(&self, found: &Type, out: &mut BytesMut) -> std::result::Result<IsNull, BoxError> {
        let bytes = self.write(found).map_err(|e| format!("the parameter {}: {e}", self.name))?;
        out.extend_from_slice(bytes.as_deref().unwrap_or_default());
        Ok(if bytes.is_some() { IsNull::No } else { IsNull::Yes })
    }

    fn accepts(_: &Type) -> bool {
        true
    }

    fn to_sql_checked(&self, found: &Type, out: &mut BytesMut) -> std::result::Result<IsNull, BoxError> {
        self.to_sql(found, out)
    }
}

/// A column the statement returns, as it was typed.
#[doc(hidden)]
pub struct Column {
    pub name: &'static str,
    pub ty: PgType,
    /// The type's name without its schema, an array's element's, which names one with no id of its own.
    pub sql: &'static str,
    pub array: bool,
}

impl Column {
    /// Whether a value of `found` is read as one of the type the column was typed with.
    fn is(&self, found: &Type) -> bool {
        let one = |found: &Type, id: u32| {
            let found = base(found);
            if id == 0 { found.name() == self.sql } else { same_form(found.oid(), id) }
        };
        match base(found).kind() {
            Kind::Array(element) if self.array => one(element, self.ty.element),
            _ => !self.array && one(found, self.ty.id),
        }
    }
}

/// `ty`, or the type a domain is over.
fn base(mut ty: &Type) -> &Type {
    while let Kind::Domain(over) = ty.kind() {
        ty = over;
    }
    ty
}

/// Where a row holds each of its statement's columns.
#[doc(hidden)]
pub struct Places(Option<Vec<usize>>);

/// A column's bytes, none for NULL.
struct Raw<'a>(Option<&'a [u8]>);

impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> std::result::Result<Self, BoxError> {
        Ok(Raw(Some(raw)))
    }

    fn from_sql_null(_: &Type) -> std::result::Result<Self, BoxError> {
        Ok(Raw(None))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

impl Places {
    /// Finds each of the statement's columns in the first of its rows, by name, and holds it to its type.
    fn find(row: &Row, columns: &[Column]) -> Result<Places> {
        let found = row.columns();
        let places = crate::find(found.iter().map(|column| column.name()), columns.iter().map(|column| column.name)).map_err(|(name, why)| column(&name, why.unwrap_or("this database's result has no column of this name")))?;
        let places = Places(places);
        for (i, typed) in columns.iter().enumerate() {
            let ty = found[places.at(i)].type_();
            if !typed.is(ty) {
                let array = if typed.array { "[]" } else { "" };
                return Err(column(typed.name, format!("it was {}{array} when the query was typed, and is {ty} on this database: build again on this database's schema", typed.sql)));
            }
        }
        Ok(places)
    }

    fn at(&self, index: usize) -> usize {
        self.0.as_ref().map_or(index, |places| places[index])
    }

    fn value<'r, T>(&self, row: &'r Row, index: usize, read: impl FnOnce(&Type, &'r [u8]) -> std::result::Result<T, BoxError>) -> Result<Option<T>> {
        let at = self.at(index);
        let found = &row.columns()[at];
        let Raw(raw) = row.try_get(at)?;
        raw.map(|raw| read(found.type_(), raw)).transpose().map_err(|e| column(found.name(), e))
    }

    fn not_null<T>(&self, row: &Row, index: usize, value: Option<T>) -> Result<T> {
        value.ok_or_else(|| column(row.columns()[self.at(index)].name(), "it is NULL, where Reylo inferred it never is"))
    }

    pub fn read_opt<T: PgBinary>(&self, row: &Row, index: usize) -> Result<Option<T>> {
        self.value(row, index, |ty, raw| T::decode_pg_binary(raw, ty.oid()))
    }

    pub fn read<T: PgBinary>(&self, row: &Row, index: usize) -> Result<T> {
        self.read_opt(row, index).and_then(|value| self.not_null(row, index, value))
    }

    /// A row value, or an array of them, by its fields' names.
    pub fn read_row_opt<T: PgBinary>(&self, row: &Row, index: usize, typed: &PgFields) -> Result<Option<T>> {
        self.value(row, index, |ty, raw| crate::row_order::read_row_as(&Live::of_tokio(ty), ty.name(), typed, raw))
    }

    pub fn read_row<T: PgBinary>(&self, row: &Row, index: usize, typed: &PgFields) -> Result<T> {
        self.read_row_opt(row, index, typed).and_then(|value| self.not_null(row, index, value))
    }
}

/// A row, as the query's own.
pub(crate) type Decode<T> = fn(&Row, &Places) -> Result<T>;

/// The UUID a column holds, for a field of the crate's own row declared a `Uuid`.
#[cfg(feature = "uuid")]
#[doc(hidden)]
pub fn uuid<T: crate::uuids::HoldsUuid>(held: Result<T>, name: &str, sql: &str) -> Result<T::Uuid> {
    held?.uuid().map_err(|source| column(name, format!("{source}, in the query `{sql}`")))
}

/// The statement's one row.
#[doc(hidden)]
pub async fn exactly_one<C: Connection + ?Sized, T>(db: &C, sent: Sent<'static, '_>, decode: Decode<T>) -> Result<T> {
    at_most_one(db, sent, decode).await?.ok_or(Error::RowNotFound)
}

/// The statement's row if it returned one; a second is an [`UnexpectedRow`].
#[doc(hidden)]
pub async fn at_most_one<C: Connection + ?Sized, T>(db: &C, sent: Sent<'static, '_>, decode: Decode<T>) -> Result<Option<T>> {
    let (sql, columns) = (sent.sql, sent.columns);
    let mut rows = std::pin::pin!(db.rows(sent).await?);
    let Some(first) = rows.try_next().await? else { return Ok(None) };
    if rows.try_next().await?.is_some() {
        return Err(Error::UnexpectedRow(UnexpectedRow { sql }));
    }
    decode(&first, &Places::find(&first, columns)?).map(Some)
}

/// Every row the statement returned.
#[doc(hidden)]
pub async fn many<C: Connection + ?Sized, T>(db: &C, sent: Sent<'_, '_>, decode: Decode<T>) -> Result<Vec<T>> {
    let columns = sent.columns;
    let mut rows = std::pin::pin!(db.rows(sent).await?);
    let (mut out, mut places) = (Vec::new(), None);
    while let Some(row) = rows.try_next().await? {
        out.push(next(&row, columns, &mut places, decode)?);
    }
    Ok(out)
}

/// A row of many, whose columns the first one's places stand for.
fn next<T>(row: &Row, columns: &[Column], places: &mut Option<Places>, decode: Decode<T>) -> Result<T> {
    if places.is_none() {
        *places = Some(Places::find(row, columns)?);
    }
    decode(row, places.as_ref().expect("found above"))
}

/// How many rows a statement that returns none wrote.
#[doc(hidden)]
pub async fn affected<C: Connection + ?Sized>(db: &C, sent: Sent<'_, '_>) -> Result<u64> {
    Ok(db.execute(sent).await?)
}

/// The statement's rows, each decoded as it arrives.
#[doc(hidden)]
pub fn stream<'e, T: Send + 'e>(rows: impl Future<Output = std::result::Result<RowStream, tokio_postgres::Error>> + Send + 'e, columns: &'static [Column], decode: Decode<T>) -> futures_core::stream::BoxStream<'e, Result<T>> {
    let mut places = None;
    Box::pin(rows.try_flatten_stream().map(move |row| next(&row?, columns, &mut places, decode)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom(name: &str, id: u32, kind: Kind) -> Type {
        Type::new(name.into(), id, kind, "public".into())
    }

    #[test]
    fn a_column_is_held_to_the_type_it_was_typed_with() {
        let text = Column { name: "c", ty: PgType::of(25), sql: "text", array: false };
        assert!([Type::TEXT, Type::VARCHAR, Type::BPCHAR, Type::NAME].iter().all(|ty| text.is(ty)));
        assert!(![Type::INT4, Type::TEXT_ARRAY, Type::BYTEA, Type::JSON].iter().any(|ty| text.is(ty)));
        // A domain's array has an id of its own, and its elements are the domain's.
        let email = custom("email", 20001, Kind::Domain(Type::TEXT));
        let emails = Column { name: "c", ty: PgType::array(1009, 25), sql: "text", array: true };
        assert!(emails.is(&custom("_email", 20002, Kind::Array(email.clone()))) && emails.is(&Type::TEXT_ARRAY) && !emails.is(&email));
        let mood = Column { name: "c", ty: PgType::OTHER, sql: "mood", array: false };
        let of = |name: &str| custom(name, 20003, Kind::Enum(vec!["ok".into()]));
        assert!(mood.is(&of("mood")) && !mood.is(&of("feeling")) && !mood.is(&Type::TEXT));
        let ids = Column { name: "c", ty: PgType::of(30), sql: "oidvector", array: false };
        assert!(ids.is(&Type::OID_VECTOR));
    }

    #[test]
    fn a_parameter_only_the_database_knows_is_left_to_it() {
        let arg = |ty| Arg::new("p", ty, &1i32);
        assert_eq!((arg(PgType::of(23)).declared(), arg(PgType::OTHER).declared().oid()), (Type::INT4, 0));
        assert_eq!(arg(PgType::of(23)).write(&Type::INT4).unwrap().unwrap(), &1i32.to_be_bytes()[..]);
        let null: Option<i32> = None;
        let owned = [arg(PgType::of(23)).owned(), Arg::new("p", PgType::of(23), &null).owned()];
        assert_eq!(owned.each_ref().map(|arg| arg.write(&Type::INT4).unwrap().map(|bytes| bytes.into_owned())), [Some(1i32.to_be_bytes().to_vec()), None]);
        // Four bytes that a float4 would read as another number.
        assert!(arg(PgType::of(23)).write(&Type::FLOAT4).is_err());
        let id = custom("id", 20001, Kind::Domain(Type::INT4));
        assert!(arg(PgType::of(23)).write(&id).is_ok());
    }
}
