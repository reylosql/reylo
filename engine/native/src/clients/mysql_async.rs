//! The MySQL engine's needs answered over a `mysql_async` connection: a describe from the
//! server's prepare, its column and parameter definitions as mysql2 reports them, and a catalog
//! query with its values written into the text, as mysql2's `query()` writes them.

use crate::{server_errors, AnswerCache, Analysis, AsyncAnswerer, DbError, HostError, HostErrorKind as Kind, ReplayError};
use ::mysql_async::prelude::Queryable;
use ::mysql_async::{Conn, DriverError, Statement, Value as My};
use mysql_common::named_params::ParsedNamedParams;
use reylo_engine_core::api::Columns;
use reylo_engine_core::database::Database;
use reylo_engine_core::errors::Does;
use reylo_engine_mysql::Mysql;
use serde_json::{json, Value};
use std::future::Future;

/// The error a server answers a lock waited for until `lock_wait_timeout` with.
const LOCK_WAIT_TIMEOUT: u16 = 1205;

/// The error a server's parser answers a statement with that it can't read, before it runs any of it.
const PARSE_ERROR: u16 = 1064;

/// The error a server answers a statement `KILL QUERY` interrupted with.
const QUERY_INTERRUPTED: u16 = 1317;

/// How long a prepare may go unanswered. MySQL's prepare can count a parameter it sends no
/// definition for, as it does for a parameter alone as a sort key of a query it merges into another
/// (`select k from (select ? as k from t order by 1) d`), and a client that reads the reply by the
/// count, as mysql_async does, waits for one more definition without end. A server held up by a lock
/// or a failover also leaves a prepare unanswered, for a while. Past the deadline a query of the
/// connection's own tells them apart ([`unanswered`]).
const PREPARE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);

/// How long the query that follows an unanswered prepare may take ([`unanswered`]).
const PROBE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// The statement's error where its prepare's reply ended short.
const SHORT: &str = "MySQL's prepare of this statement sent fewer parameter definitions than it counted, so the statement is not typed. A parameter alone as a sort key of a derived table or a WITH query, by position or by name, is one it leaves out: sort by a column, or by case :p when 'name' then name end";

/// The error where a prepare went unanswered for a reason of the server's.
const STALLED: &str = "MySQL's prepare of this statement did not answer within 20 seconds, as a server held up by a lock or a failover does: run the analysis again";

/// The error where the server reads the statement and the client would change it ([`prepare`]).
const MISREAD: &str = "The MySQL client Reylo prepares statements with reads a colon and a name inside one of this statement's strings or comments as a parameter, so the statement is not typed: pass the string as a parameter, or write a space before its opening quote where a - or / stands there";

/// What a MySQL describe is answered with.
pub type Describe = <Mysql as Database>::Describe;

/// A session's `character_set_results`, which an analysis runs without: a prepare's column then names
/// the set of the value itself, an expression's and a view's column's too, where it otherwise names
/// the one results are sent in. The engine reads MySQL's JSON writer by it, which writes text of a set
/// whose every character takes two bytes or more as its bytes. Text comes in its own set while it is
/// held, which need not be UTF-8: a read of it takes bytes.
#[derive(Default)]
pub struct Results(Held);

#[derive(Default)]
enum Held {
    /// As the session has it.
    #[default]
    No,
    /// NULL, with the name to put back where the session had one.
    Yes(Option<String>),
}

impl Results {
    /// Sets it to NULL, unless it is held already. A session that won't say what it has, or that
    /// refuses NULL, is left as it is, and asked again by the next analysis.
    pub async fn hold(&mut self, conn: &mut Conn) {
        if let Held::Yes(_) = self.0 {
            return;
        }
        match conn.query_first::<Option<String>, _>("select @@session.character_set_results").await {
            // NULL already, which TiDB writes as an empty name.
            Ok(Some(None)) => self.0 = Held::Yes(None),
            Ok(Some(Some(name))) if name.is_empty() => self.0 = Held::Yes(None),
            // A character set's name is letters, digits and underscores.
            Ok(Some(Some(name))) if name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
                if conn.query_drop("set session character_set_results = NULL").await.is_ok() {
                    self.0 = Held::Yes(Some(name));
                }
            }
            _ => {}
        }
    }

    /// Puts back what the session had. Until that succeeds, text still comes in its own set.
    pub async fn restore(&mut self, conn: &mut Conn) -> ::mysql_async::Result<()> {
        if let Held::Yes(Some(name)) = &self.0 {
            conn.query_drop(format!("set session character_set_results = {name}")).await.map_err(|e| match e {
                ::mysql_async::Error::Server(mut e) => {
                    e.message = format!("cannot put back the session's character_set_results: {}", e.message);
                    ::mysql_async::Error::Server(e)
                }
                e => e,
            })?;
        }
        self.0 = Held::No;
        Ok(())
    }
}

/// The analysis of `sql`, its needs answered over `conn`, a connection lent for it: the session's
/// `character_set_results` ([`Results`]) is put back before this returns, unless a prepare went
/// unanswered, and where it can't be, the analysis fails with why.
pub async fn analyze(conn: &mut Conn, sql: &str, cache: &mut AnswerCache<Describe>) -> Result<Analysis, ReplayError<HostError>> {
    let mut results = Results::default();
    let (analysis, _) = replay(conn, &mut results, async |answers| crate::replay::run_async::<Mysql, _>(sql, answers, cache).await).await;
    // A connection a prepare left unanswered serves nothing more, the setting's restore included.
    if matches!(&analysis, Err(ReplayError::Host(e)) if e.kind == Kind::Unanswered) {
        return analysis;
    }
    match results.restore(conn).await {
        Ok(()) => analysis,
        // Whatever the analysis gave, the connection no longer reads as its caller set it.
        Err(e) => Err(ReplayError::Host(failed(e, |m| m))),
    }
}

/// [`analyze`] over a connection of Reylo's own, which keeps `results` held from one analysis to the
/// next. Whatever reads text in the session's own character set restores it first, a connection that
/// replaces this one starts from the default, and a caller that stops waiting gives the connection up.
///
/// With the analysis, whether it spent the session, which its caller then closes, and opens another
/// for the next. MySQL's prepare evaluates what it folds of a statement's constant expressions, a
/// call compared with a BIGINT column or written in an IN list among them, as its plan does: a
/// GET_LOCK there is taken by the describe itself, and waited for where another session holds it, for
/// as long as the call says, which the server does past the prepare's deadline too; an assignment
/// sets its variable, which a later statement on the session reads, and is planned by. So a session
/// is spent where a prepare on it ran and the statement, itself or through a view it reads, may leave
/// state there, or the engine can't say ([`reylo_engine_core::api::Analysis::does`]), whether or not
/// the statement was then refused; and where a prepare went unanswered, whose reply may yet come. One
/// that answers lets go of its named locks here, before the analysis is given: a server is told of a
/// session's end without a reply, and ends it, locks and all, in its own time.
pub async fn analyze_holding(conn: &mut Conn, results: &mut Results, sql: &str, cache: &mut AnswerCache<Describe>) -> (Result<Analysis, ReplayError<HostError>>, bool) {
    let (analysis, ran) = replay(conn, results, async |answers| crate::replay::run_async::<Mysql, _>(sql, answers, cache).await).await;
    spending(conn, analysis, ran, |analysis| analysis.does.as_ref()).await
}

/// The columns of `sql`'s result alone ([`reylo_engine_core::api::Asks::Columns`]), as
/// [`analyze_holding`] reads its analysis, with whether they spent the session.
pub async fn columns_holding(conn: &mut Conn, results: &mut Results, sql: &str, cache: &mut AnswerCache<Describe>) -> (Result<Columns, ReplayError<HostError>>, bool) {
    let (columns, ran) = replay(conn, results, async |answers| crate::replay::columns_async::<Mysql, _>(sql, answers, cache).await).await;
    spending(conn, columns, ran, |columns| columns.does.as_ref()).await
}

/// What a replay settled over `conn`, with whether it spent the session ([`analyze_holding`]): where
/// a prepare of the statement `ran` and what it `does` may leave state on the session.
async fn spending<T>(conn: &mut Conn, settled: Result<T, ReplayError<HostError>>, ran: bool, does: impl Fn(&T) -> Option<&Does>) -> (Result<T, ReplayError<HostError>>, bool) {
    if matches!(&settled, Err(ReplayError::Host(e)) if e.kind == Kind::Unanswered) {
        return (settled, true);
    }
    let spent = ran && settled.as_ref().map_or(true, |settled| does(settled).is_none_or(|does| does.session));
    if spent {
        let _ = conn.query_drop("do release_all_locks()").await;
    }
    (settled, spent)
}

/// What `run` settles over `conn`, with `results` held ([`Results`]), and whether a prepare of the
/// statement ran there ([`Answers::ran`]).
async fn replay<T>(conn: &mut Conn, results: &mut Results, run: impl AsyncFnOnce(&mut Answers<'_>) -> T) -> (T, bool) {
    results.hold(conn).await;
    let mut answers = Answers { conn, ran: false };
    let settled = run(&mut answers).await;
    (settled, answers.ran)
}

/// `sql` prepared as it is written, or `None` where the server reads it and the client would send it
/// another text. mysql_async takes a `:name` of its own in every text it prepares: it sends a `?` in
/// its place, or refuses a text that holds a `?` too, and has no call that sends a text as it is.
/// MySQL has no such parameter, so where the client finds one, the text has a syntax error there, or
/// the client took a string or a comment for code. The server tells which: its own PREPARE, sent as
/// a query, which the client leaves alone, reads the text whole.
pub(crate) async fn prepare(conn: &mut Conn, sql: &str) -> ::mysql_async::Result<Option<Statement>> {
    if !misread(sql) {
        return conn.prep(sql).await.map(Some);
    }
    conn.query_drop(format!("prepare reylo_misread from {}", literal(sql))).await?;
    conn.query_drop("deallocate prepare reylo_misread").await?;
    Ok(None)
}

/// Whether the client finds a parameter of its own in `sql` ([`prepare`]).
fn misread(sql: &str) -> bool {
    ParsedNamedParams::parse(sql.as_bytes()).map_or(true, |read| !read.params().is_empty())
}

/// The engine's needs, answered over a connection.
struct Answers<'a> {
    conn: &'a mut Conn,
    /// Whether the server may have run some of a statement it was sent to prepare: any but one its
    /// parser refused, or that gave up waiting for a table's lock, which both come before it folds.
    ran: bool,
}

impl AsyncAnswerer<Describe> for Answers<'_> {
    type Error = HostError;

    fn describe(&mut self, sql: &str) -> impl Future<Output = Result<Result<Describe, DbError>, HostError>> + Send {
        let Answers { conn, ran } = self;
        async move {
            let Ok(prepared) = tokio::time::timeout(PREPARE_DEADLINE, prepare(conn, sql)).await else {
                *ran = true;
                return unanswered(conn).await;
            };
            *ran |= !matches!(&prepared, Err(e) if lock(e).is_some() || matches!(e, ::mysql_async::Error::Server(e) if e.code == PARSE_ERROR));
            match prepared {
                Ok(None) => Ok(Err(DbError { message: MISREAD.to_string(), code: None, position: None })),
                Ok(Some(statement)) => {
                    let columns: Vec<Value> = statement.columns().iter().map(|c| json!({ "name": c.name_str(), "type": c.column_type() as u8, "flags": c.flags().bits(), "charset": c.character_set(), "length": c.column_length(), "decimals": c.decimals(), "schema": c.schema_str(), "org_table": c.org_table_str(), "org_name": c.org_name_str() })).collect();
                    let params: Vec<Value> = statement.params().iter().map(|p| json!({ "type": p.column_type() as u8, "flags": p.flags().bits(), "charset": p.character_set() })).collect();
                    conn.close(statement).await.map_err(|e| failed(e, |m| m))?;
                    serde_json::from_value(json!({ "columns": columns, "params": params })).map(Ok).map_err(|e| HostError::new(Kind::Host, e.to_string()))
                }
                // Another session's metadata lock on a table the statement names ([`lock`]).
                Err(e) if lock(&e).is_some() => Err(lock(&e).expect("matched")),
                // A prepare interrupted (ER_QUERY_INTERRUPTED), as by `KILL QUERY` while it waited on
                // such a lock: the interruption is the server's, and says nothing of the statement
                // either, so nothing is kept as its error.
                Err(::mysql_async::Error::Server(e)) if e.code == QUERY_INTERRUPTED => Err(HostError::new(Kind::Transient, format!("The server interrupted the analysis of this statement: {} ({})", e.message, e.code)).code(e.code.to_string())),
                // Any other error that is not the statement's, as a deadlock, the server's memory, its
                // limit on prepared statements or a Vitess tablet not serving: the next analysis asks again.
                Err(::mysql_async::Error::Server(e)) if !server_errors::mysql(e.code, Some(&e.state), Some(&e.message)) => Err(HostError::new(Kind::Transient, format!("The server failed the analysis of this statement for a reason of its own, so run it again: {} ({})", e.message, e.code)).code(e.code.to_string())),
                // The server's error number, which the engine names in its message.
                Err(::mysql_async::Error::Server(e)) => Ok(Err(DbError { message: e.message, code: Some(e.code.to_string()), position: None })),
                Err(e) => Err(failed(e, |m| format!("the prepare did not reach the server: {m}"))),
            }
        }
    }

    fn query(&mut self, sql: &str, params: &[Value]) -> impl Future<Output = Result<Result<Vec<Vec<Value>>, DbError>, HostError>> + Send {
        let conn = &mut *self.conn;
        async move {
            let text = interpolate(sql, params).ok_or_else(|| HostError::new(Kind::Host, format!("cannot write {params:?} into the catalog query\n    {sql}")))?;
            let catalog = |e| failed(e, |m| format!("catalog query failed: {m}\n    {sql}"));
            let mut result = conn.query_iter(text).await.map_err(catalog)?;
            let types: Vec<u8> = result.columns_ref().iter().map(|c| c.column_type() as u8).collect();
            let mut rows = Vec::new();
            while let Some(row) = result.next().await.map_err(catalog)? {
                rows.push(row.unwrap().into_iter().zip(&types).map(|(value, code)| decoded(value, *code)).collect());
            }
            Ok(Ok(rows))
        }
    }
}

/// A prepare unanswered past [`PREPARE_DEADLINE`], by a query of the connection's own that echoes a
/// text no reply holds. Where the echo comes back at once, nothing else was coming: the prepare's
/// reply arrived whole and ended short, the statement's error, over a connection that serves the next
/// request as before. Otherwise its reply may still come, and the connection serves nothing more.
async fn unanswered(conn: &mut Conn) -> Result<Result<Describe, DbError>, HostError> {
    let echo = format!("reylo {:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    match tokio::time::timeout(PROBE_DEADLINE, conn.query_first::<String, _>(format!("select '{echo}'"))).await {
        Ok(Ok(Some(back))) if back == echo => Ok(Err(DbError { message: SHORT.to_string(), code: None, position: None })),
        _ => Err(HostError::new(Kind::Unanswered, STALLED)),
    }
}

/// The message of a lock timeout: a round waited until `lock_wait_timeout` for another session's
/// metadata lock on a table the statement names.
const LOCKED: &str = "A table this statement names is locked by another session, and the analysis stopped waiting for it at lock_wait_timeout. Run it again once the lock is released: SHOW PROCESSLIST lists the session that holds it";

/// What an error is where it is another session's metadata lock on a table the statement names,
/// waited for until `lock_wait_timeout` (ER_LOCK_WAIT_TIMEOUT): not an answer to what was asked,
/// whichever round met it, so nothing is kept as the statement's error, and the next analysis asks
/// again. Every round over a connection (each prepare and catalog query of an analysis, the plan read
/// for its note, the schema's fingerprint, a host's own query) reads an error here first, so that
/// each meets a lock the same way.
pub fn lock(e: &::mysql_async::Error) -> Option<HostError> {
    match e {
        ::mysql_async::Error::Server(s) if s.code == LOCK_WAIT_TIMEOUT => Some(HostError::new(Kind::Locked, LOCKED).code(s.code.to_string())),
        _ => None,
    }
}

/// A call that failed with `e` other than as a describe's answer, by what failed: a lock waited for
/// as a lock ([`lock`]), the server's error, `worded` as the caller says it, with its number, the
/// connection lost ([`lost`]), and anything else, as what the client refused to send, the host's: the
/// server never saw it, and goes on answering.
pub fn failed(e: ::mysql_async::Error, worded: impl FnOnce(String) -> String) -> HostError {
    lock(&e).unwrap_or_else(|| match &e {
        ::mysql_async::Error::Server(s) => HostError::new(Kind::Catalog, worded(message(&e))).code(s.code.to_string()),
        _ => HostError::new(if lost(&e) { Kind::Lost } else { Kind::Host }, worded(message(&e))),
    })
}

/// Whether `e` is the connection's: one that failed, or that the client had closed already.
pub(crate) fn lost(e: &::mysql_async::Error) -> bool {
    matches!(e, ::mysql_async::Error::Io(_) | ::mysql_async::Error::Driver(DriverError::ConnectionClosed))
}

/// A catalog query with its values written into the text: each `?` in turn, a string as every
/// session reads it ([`literal`]).
pub fn interpolate(sql: &str, params: &[Value]) -> Option<String> {
    let mut out = String::with_capacity(sql.len());
    let mut params = params.iter();
    for c in sql.chars() {
        if c != '?' {
            out.push(c);
            continue;
        }
        match params.next()? {
            Value::Null => out.push_str("NULL"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Number(n) => out.push_str(&n.to_string()),
            Value::String(s) => out.push_str(&literal(s)),
            _ => return None,
        }
    }
    params.next().is_none().then_some(out)
}

/// A string as a MySQL literal that every session reads as written, whatever its `sql_mode`: a quote
/// doubled and every other character as it is, where [`quote`]'s `\'` and `\n` are text under
/// NO_BACKSLASH_ESCAPES. A backslash alone has no such spelling, so it is escaped, as a session
/// without that mode reads it, and NUL with it.
fn literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        match c {
            '\0' => out.push_str("\\0"),
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// A string as a MySQL literal, by `sqlstring`'s escapes, as mysql2's `query()` and the drivers
/// that write a value into the statement's text write it.
pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        match c {
            '\0' => out.push_str("\\0"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{1a}' => out.push_str("\\Z"),
            '"' => out.push_str("\\\""),
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// One value of a text result as mysql2 hands it to the host: a number for the integer and
/// floating types, a string for the rest.
pub fn decoded(value: My, code: u8) -> Value {
    match value {
        My::NULL => Value::Null,
        My::Bytes(bytes) => {
            let text = String::from_utf8_lossy(&bytes).to_string();
            match code {
                1 | 2 | 3 | 8 | 9 | 13 => text.parse::<i64>().map(Value::from).or_else(|_| text.parse::<u64>().map(Value::from)).unwrap_or(Value::String(text)),
                4 | 5 => text.parse::<f64>().map(Value::from).unwrap_or(Value::String(text)),
                _ => Value::String(text),
            }
        }
        My::Int(n) => json!(n),
        My::UInt(n) => json!(n),
        My::Float(f) => json!(f),
        My::Double(f) => json!(f),
        other => Value::String(other.as_sql(true)),
    }
}

/// An error as a message: the server's with its code, any other as it prints itself.
pub fn message(e: &::mysql_async::Error) -> String {
    match e {
        ::mysql_async::Error::Server(e) => format!("{} ({})", e.message, e.code),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_catalog_query_takes_its_values_as_every_session_reads_them() {
        assert_eq!(interpolate("select find_in_set(t, ?)", &[json!("users,it's \"x\"\n\\")]).as_deref(), Some("select find_in_set(t, 'users,it''s \"x\"\n\\\\')"));
        assert_eq!(interpolate("select ?, ?", &[json!(1), Value::Null]).as_deref(), Some("select 1, NULL"));
        assert_eq!(interpolate("select ?", &[]), None);
        assert_eq!(decoded(My::Bytes(b"12".to_vec()), 8), json!(12));
        assert_eq!(decoded(My::Bytes(b"12".to_vec()), 253), json!("12"));
        assert_eq!(decoded(My::NULL, 253), Value::Null);
    }

    /// The client's `:name` is no MySQL: it is found where the text has one as code, and where the
    /// client reads a string or a comment as code.
    #[test]
    fn a_text_the_client_would_change_is_told_from_one_it_sends_as_written() {
        for sql in ["insert into t values ::rows(?)", "select :a", "select ?, :a", "select 10 -'1:b'", "select /*+ :b */ 1", r"select '\', 'a:b'"] {
            assert!(misread(sql), "{sql}");
        }
        for sql in ["select ?", "select ':a', \":b\", `:c`, ? -- :d", "select @n := ? /* :e */", "select j->>'$.a:b' from t where at > '10:30'"] {
            assert!(!misread(sql), "{sql}");
        }
    }

    #[test]
    fn what_the_client_refuses_to_send_is_not_a_lost_connection() {
        let kind = |e: ::mysql_async::Error| failed(e, |m| m).kind;
        assert_eq!(kind(DriverError::MixedParams.into()), Kind::Host);
        assert_eq!(kind(DriverError::ConnectionClosed.into()), Kind::Lost);
        assert_eq!(kind(std::io::Error::from(std::io::ErrorKind::ConnectionReset).into()), Kind::Lost);
    }

    /// A connection a caller lends, on the server `REYLO_TEST_MYSQL` names: its session keeps its
    /// `character_set_results`, a set's name, NULL, or one the analysis can't read, and is sent a SET
    /// only where there is a name to put back.
    #[test]
    fn a_lent_session_keeps_its_character_set_results() {
        let Ok(url) = std::env::var("REYLO_TEST_MYSQL") else {
            eprintln!("skipped: REYLO_TEST_MYSQL is not set");
            return;
        };
        // Each with its own limit, which `sql_select_limit` leaves.
        async fn setting(conn: &mut Conn) -> Option<String> {
            conn.query_first("select @@session.character_set_results limit 1").await.unwrap().expect("a row")
        }
        async fn sets(conn: &mut Conn) -> u64 {
            conn.query_first("select count_star from performance_schema.events_statements_summary_by_thread_by_event_name where thread_id = ps_current_thread_id() and event_name = 'statement/sql/set_option' limit 1").await.unwrap().expect("a row")
        }
        // Text in a set that only a prepare with no `character_set_results` names.
        const SQL: &str = "select json_object('v', convert('a' using ucs2)) as v";
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let mut conn = Conn::from_url(&url).await.expect("the test server");
            for (own, expected) in [(None, 0), (Some("latin1"), 2), (Some("utf8mb4"), 2)] {
                conn.query_drop(format!("set session character_set_results = {}", own.unwrap_or("NULL"))).await.unwrap();
                for _ in 0..2 {
                    let before = sets(&mut conn).await;
                    let analysis = analyze(&mut conn, SQL, &mut AnswerCache::default()).await.unwrap_or_else(|e| panic!("{own:?}: {e}"));
                    assert!(analysis.diagnostics.iter().any(|d| d.message.contains("UTF-16")), "{own:?}: {:?}", analysis.diagnostics);
                    assert_eq!(sets(&mut conn).await - before, expected, "{own:?}");
                    assert_eq!(setting(&mut conn).await.as_deref(), own);
                }
            }
            // The setting's read answers no row: nothing is set.
            conn.query_drop("set session sql_select_limit = 0").await.unwrap();
            let read: Option<Option<String>> = conn.query_first("select @@session.character_set_results").await.unwrap();
            assert_eq!(read, None);
            let before = sets(&mut conn).await;
            let _ = analyze(&mut conn, SQL, &mut AnswerCache::default()).await;
            assert_eq!(sets(&mut conn).await - before, 0);
            assert_eq!(setting(&mut conn).await.as_deref(), Some("utf8mb4"));
            conn.disconnect().await.unwrap();
        });
    }
}
