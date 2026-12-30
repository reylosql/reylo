//! The SQL Server engine's needs answered over a `tiberius` connection. Every need is a query
//! (the describe is two catalog queries, [`reylo_engine_sqlserver::sqlserver`]), its values bound as
//! `@P1`, `@P2`, … and its first result set's values handed back as JSON.

use crate::{server_errors, AnswerCache, Analysis, AsyncAnswerer, DbError, HostError, HostErrorKind as Kind, ReplayError};
use ::tiberius::{Client, ColumnData, ToSql};
use futures_io::{AsyncRead, AsyncWrite};
use reylo_engine_core::api::NoDescribe;
use reylo_engine_sqlserver::sqlserver::FIRST_RESULT_SET;
use reylo_engine_sqlserver::Sqlserver;
use serde_json::{json, Value};
use std::future::Future;

/// The analysis of `sql`, its needs answered over `client`.
pub async fn analyze<S: AsyncRead + AsyncWrite + Unpin + Send>(client: &mut Client<S>, sql: &str, cache: &mut AnswerCache<NoDescribe>) -> Result<Analysis, ReplayError<HostError>> {
    crate::replay::run_async::<Sqlserver, _>(sql, &mut Answers(client), cache).await
}

/// The engine's needs, answered over a connection.
pub struct Answers<'a, S: AsyncRead + AsyncWrite + Unpin + Send>(pub &'a mut Client<S>);

impl<S: AsyncRead + AsyncWrite + Unpin + Send> AsyncAnswerer<NoDescribe> for Answers<'_, S> {
    type Error = HostError;

    fn describe(&mut self, _sql: &str) -> impl Future<Output = Result<Result<NoDescribe, DbError>, HostError>> + Send {
        async { Err(HostError::new(Kind::Host, "the SQL Server engine asks for no describe")) }
    }

    fn query(&mut self, sql: &str, params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, HostError>> + Send {
        let client = &mut *self.0;
        let (sql, params) = (sql.to_string(), params.to_vec());
        async move { rows(client, &sql, &params).await }
    }
}

/// A value bound as the type its JSON is: text, an integer, a float, a truth value, or NULL.
enum Bound {
    Text(Option<String>),
    Integer(i64),
    Float(f64),
    Truth(bool),
}

impl Bound {
    fn of(v: &Value) -> Bound {
        match v {
            Value::Null => Bound::Text(None),
            Value::Bool(b) => Bound::Truth(*b),
            Value::Number(n) => n.as_i64().map(Bound::Integer).unwrap_or_else(|| Bound::Float(n.as_f64().unwrap_or_default())),
            Value::String(s) => Bound::Text(Some(s.clone())),
            other => Bound::Text(Some(other.to_string())),
        }
    }

    fn sql(&self) -> &dyn ToSql {
        match self {
            Bound::Text(t) => t,
            Bound::Integer(n) => n,
            Bound::Float(f) => f,
            Bound::Truth(b) => b,
        }
    }
}

/// The first result set of a query, its values bound in order as `@P1`, `@P2`, …; the server's
/// error is the answer, and anything else that stops it is the host's.
pub async fn rows<S: AsyncRead + AsyncWrite + Unpin + Send>(client: &mut Client<S>, sql: &str, params: &[Value]) -> Result<Result<Vec<Vec<Value>>, DbError>, HostError> {
    let bound: Vec<Bound> = params.iter().map(Bound::of).collect();
    let refs: Vec<&dyn ToSql> = bound.iter().map(Bound::sql).collect();
    let stream = match client.query(sql, &refs).await {
        Ok(stream) => stream,
        Err(e) => return failed(e, sql),
    };
    let rows: Vec<Vec<Value>> = match stream.into_first_result().await {
        Ok(rows) => rows.into_iter().map(|row| row.into_iter().map(|v| value(&v)).collect()).collect(),
        Err(e) => return failed(e, sql),
    };
    // `sys.dm_exec_describe_first_result_set` answers a statement it cannot describe with a row
    // whose `error_number` and `error_message` say why, rather than raising the error: one that is
    // not the statement's, as another session's lock, is read as if it had been raised.
    // The main describe can carry the statement's key rows alongside the same first columns.
    if sql.contains(FIRST_RESULT_SET) {
        let error = rows.iter().find_map(|row| Some((u32::try_from(row.get(ERROR_NUMBER)?.as_u64()?).ok()?, row.get(ERROR_NUMBER + 1).and_then(Value::as_str).unwrap_or_default())));
        if let Some((code, message)) = error.filter(|(code, _)| !server_errors::sqlserver(*code)) {
            return raised(code, message).map(Err);
        }
    }
    Ok(Ok(rows))
}

/// The column of [`FIRST_RESULT_SET`]'s row that holds the number of the error it describes, with
/// its message after it.
const ERROR_NUMBER: usize = 13;

fn failed<T>(e: ::tiberius::error::Error, sql: &str) -> Result<Result<T, DbError>, HostError> {
    match e {
        ::tiberius::error::Error::Server(e) => raised(e.code(), e.message()).map(Err),
        // The connection's failure, or the client's own, as a value it can't read, over a connection
        // that goes on.
        other => {
            let kind = if lost(&other) { Kind::Lost } else { Kind::Host };
            Err(HostError::new(kind, format!("the query failed before the server's answer was read: {other}\n    {sql}")))
        }
    }
}

/// Whether `e` is the connection's.
pub fn lost(e: &::tiberius::error::Error) -> bool {
    matches!(e, ::tiberius::error::Error::Io { .. } | ::tiberius::error::Error::Tls(_))
}

/// An error the server raised, by its number, or answered as a describe's row: the statement's, which
/// the engine names in its message, or the host's.
fn raised(code: u32, message: &str) -> Result<DbError, HostError> {
    match code {
        // Another session's lock, waited for until the session's `lock_timeout` (1222): not the
        // statement's answer, so nothing is kept as its error, and the next analysis asks again.
        LOCK_TIMEOUT => Err(HostError::new(Kind::Locked, LOCKED).code(code.to_string())),
        code if server_errors::sqlserver(code) => Ok(DbError { message: message.to_string(), code: Some(code.to_string()), position: None }),
        // Any other error that is not the statement's, as a deadlock or the server's memory: the next analysis asks again.
        _ => Err(HostError::new(Kind::Transient, format!("The server failed the analysis of this statement for a reason of its own, so run it again: {message} ({code})")).code(code.to_string())),
    }
}

/// SQL Server's error for a lock waited on past the session's `lock_timeout`.
const LOCK_TIMEOUT: u32 = 1222;
const LOCKED: &str = "A table this statement names is locked by another session, and the analysis stopped waiting for it at lock_timeout. Run it again once the lock is released: sys.dm_tran_locks lists the session that holds it";

/// One value of a result as JSON: a number for an integer or a float, a truth value for a `bit`,
/// and text for the rest, a `uniqueidentifier` in lowercase and binary data as hexadecimal.
pub fn value(v: &ColumnData<'_>) -> Value {
    match v {
        ColumnData::U8(n) => json!(n),
        ColumnData::I16(n) => json!(n),
        ColumnData::I32(n) => json!(n),
        ColumnData::I64(n) => json!(n),
        ColumnData::F32(n) => json!(n),
        ColumnData::F64(n) => json!(n),
        ColumnData::Bit(b) => json!(b),
        ColumnData::String(s) => json!(s.as_deref()),
        ColumnData::Guid(g) => json!(g.map(|g| g.to_string())),
        ColumnData::Binary(b) => json!(b.as_deref().map(|b| b.iter().map(|byte| format!("{byte:02x}")).collect::<String>())),
        ColumnData::Numeric(n) => json!(n.map(|n| n.to_string())),
        ColumnData::Xml(x) => json!(x.as_deref().map(|x| x.to_string())),
        other => Value::String(format!("{other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    #[test]
    fn what_the_client_cannot_read_is_not_a_lost_connection() {
        let kind = |e| failed::<()>(e, "select 1").unwrap_err().kind;
        assert_eq!(kind(::tiberius::error::Error::Conversion("cannot read a value".into())), Kind::Host);
        assert_eq!(kind(::tiberius::error::Error::Io { kind: std::io::ErrorKind::ConnectionReset, message: "reset".to_string() }), Kind::Lost);
    }

    #[test]
    fn values_as_json() {
        assert_eq!(value(&ColumnData::I32(Some(3))), json!(3));
        assert_eq!(value(&ColumnData::Bit(Some(false))), json!(false));
        assert_eq!(value(&ColumnData::String(Some(Cow::Borrowed("decimal(10,2)")))), json!("decimal(10,2)"));
        assert_eq!(value(&ColumnData::String(None)), Value::Null);
        assert_eq!(value(&ColumnData::Binary(Some(Cow::Borrowed(&[0x0a, 0xff])))), json!("0aff"));
    }
}
