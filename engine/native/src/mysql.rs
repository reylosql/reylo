//! The MySQL program: connections over mysql_async, opened from the URL a mysql2 project writes,
//! with its TLS settings read here, since mysql_async refuses a URL parameter it does not know. A
//! MariaDB server is refused before anything is analyzed on it, as the type check refuses it
//! (src/connection.ts, `notMysql`), and each statement is analyzed over a connection by the replay
//! loop of `reylo-engine`, which keeps the connection's answers between statements. A connection
//! the server dropped while it sat idle (a restart, `wait_timeout`) is opened again for the request
//! that finds it dropped.

use crate::{Failure, Program};
use mysql_async::prelude::Queryable;
use mysql_async::{ClientIdentity, Conn, Opts, OptsBuilder, SslOpts};
use crate::clients::mysql_async::{self as answers, Describe, Results};
use crate::{AnswerCache, HostErrorKind, ReplayError};
use reylo_engine_core::api::{Analysis, Columns};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

/// How long a connection attempt may take, as mysql2's default `connectTimeout`.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The error a server answers a refused login with.
const ACCESS_DENIED: u16 = 1045;

/// The error a server answers a setting it doesn't have with.
const UNKNOWN_SYSTEM_VARIABLE: u16 = 1193;

/// Why a statement whose session the plan couldn't set to the first version of explain's JSON, or
/// couldn't read the settings of, says nothing ([`Connection::scans`]).
const UNSET: &str = "before explaining it, as its session couldn't be set to the first version of explain's JSON";

/// The connection attribute that carries the token of the host's bridge to a Unix socket.
const BRIDGE_ATTRIBUTE: &str = "reylo_bridge";

/// What every analysis connection runs once it opens: a `lock_wait_timeout` as long as a connection
/// may take to open, so that a metadata lock on a table a statement names ends the analysis with a
/// message rather than stalling the type check until it is released. The usual one is an `alter
/// table` waiting behind another session's open transaction, behind which every new statement on the
/// table queues, a prepare included. MySQL's own default waits a year. A shorter one the session
/// already has is kept. And `autocommit` on, whatever the server starts a session with: with it off,
/// the first read of the catalog opens a transaction that reads one snapshot of it until it ends, so
/// the schema's fingerprint stops moving, and a plan holds its tables' metadata locks, which stop
/// another session's ALTER TABLE, for as long as the connection stays open.
const LOCK_WAIT: &str = "set session autocommit = 1, lock_wait_timeout = cast(least(@@session.lock_wait_timeout, 10) as unsigned)";

/// How many tables a plan's one read of the catalog asks for the indexes of, two parameters each: a
/// statement that reads more tables whole takes a read for each this many, so that no read's text
/// or parameters grow with the statement.
const TABLES_AT_ONCE: usize = 64;

/// What every use of a [`Connection`]'s connection rests on ([`Connection::fresh`]).
const OPEN: &str = "a request opens its connection first";

#[derive(Default)]
pub struct Mysql {
    connections: HashMap<u64, Connection>,
    next: u64,
}

struct Connection {
    /// None where the last one was spent or lost, until the next request opens another
    /// ([`Connection::fresh`]).
    conn: Option<Conn>,
    /// The URL it was opened from, and the token of the host's bridge to a Unix socket, to open it again.
    url: String,
    bridge: Option<String>,
    /// The engine's answers, kept between statements as the loader's session keeps them.
    answers: AnswerCache<Describe>,
    /// What a session of this connection runs under, set again on a connection that replaces it.
    setup: Option<String>,
    /// Its settings held from the first analysis to the host's next query ([`Connection::query`]),
    /// which a plan reads under too, and the schema's fingerprint either way.
    results: Results,
    /// Whether the server compares table names and aliases without case, `lower_case_table_names` 1
    /// or 2, which it is started with and keeps ([`crate::scans::mysql_name`]), once a plan has read it.
    fold: Option<bool>,
    /// Whether the server has `explain_json_format_version` ([`Settings::format`]), until it says it
    /// hasn't.
    formats: bool,
    /// Whether the server has `innodb_lock_wait_timeout` ([`Settings::row_lock_wait`]), until it says
    /// it hasn't.
    row_locks: bool,
    /// The session's settings as the last plan found them and left them ([`Connection::scans`]),
    /// while nothing else may have set them: nothing the engine runs between plans does, and the
    /// host's own query, the editor's setup, a connection opened again and a plan that couldn't put
    /// them back each forget them.
    kept: Option<Settings>,
}

/// What a session runs under that a plan sets for itself and puts back ([`Connection::scans`]).
#[derive(Clone, Copy, Default)]
struct Settings {
    /// Its `lock_wait_timeout`.
    lock_wait: Option<u64>,
    /// Its `innodb_lock_wait_timeout`, which bounds a wait on a row's lock: a write's plan reads the
    /// rows of a table it finds by its key with the write's lock.
    row_lock_wait: Option<u64>,
    /// The version of the JSON its `explain format=json` answers in, `explain_json_format_version`,
    /// on a server that has it: MySQL 8.3 and later, which default to 1, and to 2 from 9.5.
    format: Option<u64>,
}

impl Settings {
    /// The plan's own value of each setting this holds: a second's wait on a table's lock and on a
    /// row's, and the first version of explain's JSON, the one version that plans every statement
    /// (the second plans no update or delete of a single table).
    fn plan(self) -> Settings {
        Settings { lock_wait: self.lock_wait.map(|_| 1), row_lock_wait: self.row_lock_wait.map(|_| 1), format: self.format.map(|_| 1) }
    }
}

impl Connection {
    /// The tables the statement reads every row of where an index could narrow the read
    /// ([`crate::scans::mysql`]), from `explain format=json` of its rewritten text. MySQL plans with
    /// the parameters' values, so each is bound to a value of its type (a null would make every
    /// comparison false and the plan empty). A statement MySQL won't plan so reports none; one
    /// whose plan ends at a key lookup that finds no row (`no matching row in const table`) reports
    /// none of the tables joined after it.
    ///
    /// The plan waits on a lock for a second at most, the least `lock_wait_timeout` and
    /// `innodb_lock_wait_timeout` MySQL takes: the analysis's prepares waited already where they had
    /// to, or were answered from what the session learned before, so a table another session holds
    /// locked stops the plan, and the lock is met as on every round. A write's plan reads the rows of
    /// a table it finds by its key with the write's lock, so a row another session holds locked stops
    /// it too, rather than holding a place in that row's queue of waiters. A type check, whose note the plan is, answers without it rather than wait;
    /// `reylo lint`, whose finding it is, says the statement wasn't checked.
    ///
    /// The plan runs with no `character_set_results`, as the analysis does ([`Results`], which holds
    /// it already after an analysis), so that every name comes back in its own set, the catalog's
    /// UTF-8, whatever set the host gave the session: in another, a name it can't hold reads as `?`
    /// and finds no index. It runs under the plan's own settings ([`Settings::plan`]), set in one
    /// statement where the session's differ. The session's own are put back after, by their numbers,
    /// in another, which the next plan then takes as they are ([`Connection::kept`]); a session
    /// under the plan's settings already is planned as it is.
    ///
    /// MySQL's optimizer evaluates what it can of a statement's expressions, and of a view's it
    /// reads, as it plans, before anything runs: a GET_LOCK there takes its lock, an assignment
    /// sets its variable, and a LOAD_FILE reads its file, on this session, which the type check
    /// keeps open. So a statement is planned only where the engine reads everything it and its
    /// views call, and none of it leaves state on the session or reaches past the database
    /// ([`unplanned`]); a trigger, a stored function and a loadable one don't run as MySQL plans.
    async fn scans(&mut self, analysis: &Analysis) -> Result<crate::scans::Planned, Value> {
        if let Some(why) = unplanned(analysis) {
            return Ok(crate::scans::Planned { scans: Vec::new(), unchecked: Some(why.to_string()), reads: None });
        }
        self.fresh().await?;
        self.results.hold(self.conn.as_mut().expect(OPEN)).await;
        let own = match self.kept.take() {
            Some(own) => Some(own),
            None => self.settings().await,
        };
        // Those of the session's own settings the plan sets its own over, where the server took them.
        let mut over = own.map_or_else(Settings::default, |own| Settings { lock_wait: own.lock_wait.filter(|&n| n != 1), row_lock_wait: own.row_lock_wait.filter(|&n| n != 1), format: own.format.filter(|&v| v != 1) });
        let took = set(self.conn.as_mut().expect(OPEN), over.plan()).await.is_ok();
        // A statement is explained only where the session answers in the first version of explain's
        // JSON, as the plan set it or found it, or the server has no other: another's plan wouldn't
        // be read, and on MySQL 8.3 and 8.4 an explain prepared under another keeps it for as long
        // as the driver keeps the statement prepared.
        let first = match own {
            Some(own) => own.format.is_none_or(|v| v == 1) || took,
            None => !self.formats,
        };
        let mut planned = if first { plan(self.conn.as_mut().expect(OPEN), analysis, self.fold == Some(true)).await } else { Ok(crate::scans::Planned { scans: Vec::new(), unchecked: Some(UNSET.to_string()), reads: None }) };
        if !took {
            over = Settings::default();
        }
        self.kept = own;
        if let Err(e) = set(self.conn.as_mut().expect(OPEN), over).await {
            self.kept = None;
            planned = planned.and(Err(answers::failed(e, |m| m)));
        }
        match planned {
            Ok(planned) => Ok(planned),
            Err(e) => {
                let gone = e.kind != HostErrorKind::Locked && self.lost().await;
                Err(crate::failed(&ReplayError::Host(e), gone))
            }
        }
    }

    /// The session's settings a plan sets for itself ([`Settings`]), in one query, and on the first
    /// plan the server's `lower_case_table_names` ([`Connection::fold`]) with them; none where the
    /// server didn't answer. A server without `explain_json_format_version`, one before MySQL 8.3,
    /// is asked without it from then on.
    async fn settings(&mut self) -> Option<Settings> {
        loop {
            let mut asked = vec!["@@session.lock_wait_timeout"];
            if self.row_locks {
                asked.push("@@session.innodb_lock_wait_timeout");
            }
            if self.formats {
                asked.push("@@session.explain_json_format_version");
            }
            if self.fold.is_none() {
                asked.push("@@lower_case_table_names");
            }
            match self.conn.as_mut().expect(OPEN).query_first::<mysql_async::Row, _>(format!("select {}", asked.join(", "))).await {
                Ok(row) => {
                    let row = row?;
                    let mut values = (0..asked.len()).map(|i| row.get_opt::<u64, _>(i).and_then(Result::ok));
                    let lock_wait = values.next().flatten();
                    let row_lock_wait = if self.row_locks { values.next().flatten() } else { None };
                    let format = if self.formats { values.next().flatten() } else { None };
                    if self.fold.is_none() {
                        self.fold = Some(values.next().flatten().is_some_and(|n| n != 0));
                    }
                    return lock_wait.map(|n| Settings { lock_wait: Some(n), row_lock_wait, format });
                }
                // A setting the server doesn't have is asked no more: the version first, which a
                // server before MySQL 8.3 lacks, then the case. Any other failure is asked again
                // at the next plan.
                Err(mysql_async::Error::Server(e)) if e.code == UNKNOWN_SYSTEM_VARIABLE && self.formats => self.formats = false,
                Err(mysql_async::Error::Server(e)) if e.code == UNKNOWN_SYSTEM_VARIABLE && self.row_locks => self.row_locks = false,
                Err(mysql_async::Error::Server(e)) if e.code == UNKNOWN_SYSTEM_VARIABLE && self.fold.is_none() => self.fold = Some(false),
                Err(_) => return None,
            }
        }
    }

    /// The rows of a query the host runs itself, under the session's own settings, such as the
    /// `character_set_results` it reads text in, which it may change. Where what an analysis held
    /// ([`Results`]) can't be put back, the query isn't run.
    async fn query(&mut self, text: String) -> Result<Vec<Vec<Value>>, Value> {
        self.kept = None;
        self.rows(text, true).await
    }

    /// The schema's fingerprint ([`crate::engines::mysql::schema_fingerprint`]), read under whatever
    /// settings the connection holds.
    async fn schema(&mut self) -> Result<crate::Schema, Value> {
        self.rows(crate::engines::mysql::schema_fingerprint::QUERY.to_string(), false).await.map(|rows| crate::Schema::of(&rows, None))
    }

    /// A query's rows, as mysql2 reads them, under the session's own settings where
    /// `own`, over the connection opened again once where it was lost; a failure is the answer the
    /// program gives for it.
    async fn rows(&mut self, text: String, own: bool) -> Result<Vec<Vec<Value>>, Value> {
        self.fresh().await?;
        let mut result = self.read(text.clone(), own).await;
        if matches!(result, Err(ref e) if !matches!(e, mysql_async::Error::Server(_))) && self.lost().await {
            self.reopen().await?;
            result = self.read(text, own).await;
        }
        // The server's error is answered as `open`'s is; a lock and any other failure as on every round.
        result.map_err(|e| match &e {
            mysql_async::Error::Server(_) if answers::lock(&e).is_none() => failure(&e),
            _ => crate::failed(&ReplayError::Host(answers::failed(e, |m| m)), false),
        })
    }

    /// [`Connection::rows`], once over the connection as it is.
    async fn read(&mut self, text: String, own: bool) -> mysql_async::Result<Vec<Vec<Value>>> {
        if own {
            self.results.restore(self.conn.as_mut().expect(OPEN)).await?;
        }
        rows(self.conn.as_mut().expect(OPEN), text).await
    }

    /// Whether the connection is gone, after a call failed with something other than the server's
    /// answer: mysql_async tells a lost connection apart from no other failure, so it is asked.
    async fn lost(&mut self) -> bool {
        match &mut self.conn {
            Some(conn) => conn.ping().await.is_err(),
            None => true,
        }
    }

    /// The connection opened where there is none; until that succeeds, every request tries again.
    async fn fresh(&mut self) -> Result<(), Value> {
        match self.conn {
            Some(_) => Ok(()),
            None => self.reopen().await,
        }
    }

    /// The connection closed, with what its session held, as a named lock.
    async fn close(&mut self) {
        if let Some(conn) = self.conn.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), conn.disconnect()).await;
        }
    }

    /// The connection opened again, as the old one was, which is closed first: an account may be held
    /// to one at a time.
    async fn reopen(&mut self) -> Result<(), Value> {
        self.close().await;
        let mut conn = connect(&self.url, self.bridge.as_deref()).await?.0;
        if let Some(setup) = &self.setup {
            mysql_async::prelude::Queryable::query_drop(&mut conn, setup).await.map_err(|e| json!({ "status": "unreachable", "message": e.to_string() }))?;
        }
        self.conn = Some(conn);
        self.results = Results::default();
        self.kept = None;
        Ok(())
    }

    /// The analysis of one statement over the connection, opened again once where the server
    /// dropped it, and closed after where the analysis spent it ([`answers::analyze_holding`]); a
    /// failure is the answer the program gives for it.
    async fn analyze(&mut self, sql: &str) -> Result<Analysis, Value> {
        self.settle(async |conn, results, answers| answers::analyze_holding(conn, results, sql, answers).await).await
    }

    /// The columns of one statement's result alone over the connection, as [`Connection::analyze`]
    /// reads its analysis ([`answers::columns_holding`]).
    async fn columns(&mut self, sql: &str) -> Result<Columns, Value> {
        self.settle(async |conn, results, answers| answers::columns_holding(conn, results, sql, answers).await).await
    }

    /// What `holding` settles over the connection, as [`Connection::analyze`] says.
    async fn settle<T>(&mut self, holding: impl AsyncFn(&mut Conn, &mut Results, &mut AnswerCache<Describe>) -> (Result<T, ReplayError<crate::HostError>>, bool)) -> Result<T, Value> {
        self.fresh().await?;
        let unanswered = |result: &Result<T, ReplayError<crate::HostError>>| matches!(result, Err(ReplayError::Host(e)) if e.kind == HostErrorKind::Unanswered);
        let (mut result, mut spent) = holding(self.conn.as_mut().expect(OPEN), &mut self.results, &mut self.answers).await;
        if !unanswered(&result) && matches!(result, Err(ReplayError::Host(_))) && self.lost().await {
            self.reopen().await?;
            (result, spent) = holding(self.conn.as_mut().expect(OPEN), &mut self.results, &mut self.answers).await;
        }
        let answer = match result {
            Ok(settled) => Ok(settled),
            Err(e) if matches!(&e, ReplayError::Host(h) if h.kind == HostErrorKind::Unanswered) => Err(crate::failed(&e, false)),
            // Another session's lock: the database answers, and the next analysis asks again. A
            // connection that went while the engine asked: the database cannot be reached.
            Err(e) => {
                let gone = matches!(&e, ReplayError::Host(h) if h.kind != HostErrorKind::Locked) && self.lost().await;
                Err(crate::failed(&e, gone))
            }
        };
        if spent {
            self.close().await;
        }
        answer
    }
}

/// Why the statement isn't planned, where it isn't ([`Connection::scans`]), in words that follow
/// "stopped planning <file>": what it does, itself and through the views it reads
/// ([`reylo_engine_core::api::Analysis::does`]), calls something that leaves state on the session
/// or reaches past the database, or the engine can't say what it calls.
fn unplanned(analysis: &Analysis) -> Option<&'static str> {
    match &analysis.does {
        Some(does) if does.unlisted.is_empty() && !does.session && !does.external => None,
        Some(does) if does.unlisted.is_empty() => Some("before it began: planning runs some of its calls, which would leave a lock or a variable on the session or reach past the database"),
        _ => Some("before it began: planning runs some of its calls, and the engine can't read them all"),
    }
}

/// `set session` of each setting `to` names, in one statement, where it names any.
async fn set(conn: &mut Conn, to: Settings) -> mysql_async::Result<()> {
    let settings = [("lock_wait_timeout", to.lock_wait), ("innodb_lock_wait_timeout", to.row_lock_wait), ("explain_json_format_version", to.format)];
    answers::set(conn, settings.into_iter().filter_map(|(name, n)| Some((name, n?)))).await
}

/// The plan of `analysis`'s statement over `conn` ([`Connection::scans`]); a failure that is not
/// the plan's own is the host's. Where `fold`, the server compares table names without case
/// ([`crate::scans::mysql_name`]).
async fn plan(conn: &mut Conn, analysis: &Analysis, fold: bool) -> Result<crate::scans::Planned, crate::HostError> {
    // MySQL resolves a key lookup with its value while it plans, so each parameter takes a value
    // of its own: two bound to one value would make a range empty and end the plan there. A
    // parameter written twice is one value, a `?` at each use.
    let order = &analysis.rewritten.order;
    let values: Vec<mysql_async::Value> = order.iter().map(|name| example(analysis.params.iter().find(|p| p.name == *name).map(|p| &p.ty.kind), order.iter().position(|n| n == name).unwrap_or(0))).collect();
    // Each read takes bytes: with no `character_set_results`, a literal comes back in its column's
    // own set, which mysql_async ends the process on where it reads it as a `String`.
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    let explained: Result<Option<Vec<u8>>, mysql_async::Error> = match answers::prepare(conn, &format!("explain format=json {}", analysis.rewritten.sql)).await {
        Ok(Some(statement)) => conn.exec_first(statement, values).await,
        Ok(None) => Ok(None),
        Err(e) => Err(e),
    };
    let plan = match explained {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok(Default::default()),
        // A lock, or a connection lost: the host's. A statement the server won't explain has no
        // plan to read.
        Err(e) if answers::lock(&e).is_some() || answers::lost(&e) => return Err(answers::failed(e, |m| m)),
        Err(e) => return Ok(crate::scans::Planned { scans: Vec::new(), unchecked: Some(format!("with an error: {e}")), reads: None }),
    };
    let Ok(plan) = serde_json::from_str::<Value>(&text(plan)) else { return Ok(Default::default()) };
    // Only a table the plan reads whole by a condition an index could serve needs the catalog: a
    // plan with none, as a key lookup's, is read without it.
    let read = crate::scans::mysql(&plan, fold);
    if !read.reads_whole() {
        return Ok(read.planned(&HashMap::new(), &HashMap::new()));
    }
    let failed = |e: mysql_async::Error| answers::failed(e, |m| m);
    // The statement as MySQL rewrote it, which names each alias's table.
    let notes: Vec<(Vec<u8>, u32, Vec<u8>)> = conn.query("show warnings").await.map_err(failed)?;
    let rewritten = notes.into_iter().find(|(_, code, _)| *code == 1003).map_or_else(String::new, |(_, _, note)| text(note));
    // Each of those tables with its database, as the rewritten statement names it, and the first
    // column of each of its indexes MySQL can read a comparison through (not a FULLTEXT or SPATIAL
    // index, nor an invisible one), [`TABLES_AT_ONCE`] tables to a query. Each name is sent in
    // hexadecimal, which reads the same in whatever character set the session's client is left in
    // (a server's `init_connect` may set another), and compared as the UTF-8 it is, and as the
    // server compares it: where it compares table names without case, the catalog keeps a table's
    // name as it was made, and the plan writes it in lower case.
    let aliases = crate::scans::mysql_aliases(&rewritten, fold);
    let hex = |name: &str| name.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    let mut leading: HashMap<(String, String), HashMap<String, String>> = HashMap::new();
    for some in read.tables(&aliases).chunks(TABLES_AT_ONCE) {
        let named = vec!["(table_schema = convert(unhex(?) using utf8mb4) and table_name = convert(unhex(?) using utf8mb4))"; some.len()].join(" or ");
        let first: Vec<(Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>)> = conn
            .exec(format!("select table_schema, table_name, index_name, column_name from information_schema.statistics where ({named}) and seq_in_index = 1 and column_name is not null and index_type not in ('FULLTEXT', 'SPATIAL') and is_visible = _utf8mb4'YES'"), some.iter().flat_map(|(db, table)| [hex(db), hex(table)]).collect::<Vec<_>>())
            .await
            .map_err(failed)?;
        for (db, table, index, column) in first {
            let name = |bytes| crate::scans::mysql_name(&text(bytes), fold);
            leading.entry((name(db), name(table))).or_default().insert(text(index), text(column));
        }
    }
    Ok(read.planned(&aliases, &leading))
}

/// A connection to the MySQL server a URL names, as the program opens one, refused where the
/// server is MariaDB, and the server's `version()`, which the open asks for that check.
pub async fn open(url: &str) -> Result<(Conn, String), Failure> {
    connect(url, None).await.map_err(|answer| Failure::of(&answer))
}

/// The statements of one command line's run, analyzed over one connection, which keeps the engine's
/// answers between them.
pub struct Session {
    connection: Connection,
    /// The server's `version()`, as `8.4.11`.
    pub version: String,
}

impl Session {
    pub async fn open(url: &str) -> Result<Session, Failure> {
        let (mut conn, version) = open(url).await?;
        let setup = lock_wait(&mut conn).await;
        Ok(Session { connection: Connection { conn: Some(conn), url: url.to_string(), bridge: None, answers: AnswerCache::until_cleared(), setup, results: Results::default(), fold: None, formats: true, row_locks: true, kept: None }, version })
    }

    /// Drops the answers kept from earlier statements, for a caller that outlives a schema change.
    pub fn forget(&mut self) {
        self.connection.answers.clear();
    }

    /// Sets the session up for text an editor sends on its own, giving up on a table's lock after `seconds`. A connection that replaces this one is set up the same way. It stays writable, since MySQL refuses to prepare a write in a read-only session, and preparing a statement writes none of its rows.
    pub async fn for_an_editor(&mut self, seconds: u32) -> Result<(), String> {
        let setup = format!("set session autocommit = 1, lock_wait_timeout = {seconds}");
        self.connection.kept = None;
        self.connection.fresh().await.map_err(|answer| Failure::of(&answer).to_string())?;
        mysql_async::prelude::Queryable::query_drop(self.connection.conn.as_mut().expect(OPEN), &setup).await.map_err(|e| e.to_string())?;
        self.connection.setup = Some(setup);
        Ok(())
    }

    pub async fn analyze(&mut self, sql: &str) -> Result<Analysis, Failure> {
        self.connection.analyze(sql).await.map_err(|answer| Failure::of(&answer))
    }

    /// The columns of a statement's result alone, for a reader of the schema that never runs the
    /// statement: what only the rest of its analysis reads is never asked
    /// ([`reylo_engine_core::api::Asks::Columns`]).
    pub async fn columns(&mut self, sql: &str) -> Result<Columns, Failure> {
        self.connection.columns(sql).await.map_err(|answer| Failure::of(&answer))
    }

    /// Runs a catalog query on this session and returns its rows as JSON values.
    pub async fn query(&mut self, sql: &str) -> Result<Vec<Vec<Value>>, Failure> {
        self.connection.query(sql.to_string()).await.map_err(|answer| Failure::of(&answer))
    }

    /// The tables the statement reads every row of where an index could narrow the read
    /// ([`Connection::scans`]).
    pub async fn scans(&mut self, analysis: &Analysis) -> Result<crate::scans::Planned, Failure> {
        self.connection.scans(analysis).await.map_err(|answer| Failure::of(&answer))
    }

    /// The schema's fingerprint ([`crate::engines::mysql::schema_fingerprint`]).
    pub async fn schema(&mut self) -> Result<crate::Schema, Failure> {
        self.connection.schema().await.map_err(|answer| Failure::of(&answer))
    }
}

/// A value of a parameter's type for MySQL to plan with, the `n`th of its kind: one no comparison
/// it plans for is sure to rule out, as a null would.
fn example(kind: Option<&reylo_engine_core::types::Kind>, n: usize) -> mysql_async::Value {
    use reylo_engine_core::types::Kind;
    let day = n % 28 + 1;
    match kind {
        Some(Kind::Boolean(_) | Kind::Integer(_) | Kind::Float(_) | Kind::Decimal(_)) => mysql_async::Value::Int(n as i64 + 1),
        Some(Kind::Date(_)) => mysql_async::Value::from(format!("2000-01-{day:02}")),
        Some(Kind::Time(_) | Kind::Duration(_)) => mysql_async::Value::from(format!("00:00:{day:02}")),
        Some(Kind::DateTime(_) | Kind::Instant(_) | Kind::ZonedDateTime(_)) => mysql_async::Value::from(format!("2000-01-{day:02} 00:00:00")),
        Some(Kind::Json(_)) => mysql_async::Value::from((n + 1).to_string()),
        _ => mysql_async::Value::from(format!("a{n}")),
    }
}

/// What names this program's analyses in `reylo/.cache/` beside the statement and the schema
/// ([`Program::fingerprint`]), whichever host writes them: this program for the type check, or a Rust
/// build (reylo-build).
pub fn cache_fingerprint() -> String {
    crate::cache_fingerprint(crate::engines::mysql::FINGERPRINT, &[])
}

/// The schema's fingerprint, read over `conn` as every host reads it, each value as mysql2 decodes
/// it, so that each reads the entries the others write ([`crate::Schema`],
/// [`crate::engines::mysql::schema_fingerprint`]).
pub async fn schema(conn: &mut Conn) -> mysql_async::Result<crate::Schema> {
    Ok(crate::Schema::of(&rows(conn, crate::engines::mysql::schema_fingerprint::QUERY.to_string()).await?, None))
}

impl Program for Mysql {
    fn call(&self, request: &str) -> String {
        reylo_engine_core::api::call::<crate::engines::mysql::Mysql>(request)
    }

    fn fingerprint(&self) -> String {
        cache_fingerprint()
    }

    async fn serve_runs(&mut self, _: &[Value]) -> Option<Vec<Value>> {
        None
    }

    async fn serve(&mut self, request: &Value) -> Option<Value> {
        let op = crate::Op::of(request)?;
        let id = request["conn"].as_u64().unwrap_or(0);
        let sql = request["sql"].as_str().unwrap_or_default();
        Some(match op {
            crate::Op::Open => {
                let url = request["url"].as_str().unwrap_or_default();
                let bridge = request["bridge"].as_str().map(String::from);
                match connect(url, bridge.as_deref()).await {
                    Ok((mut conn, version)) => {
                        let setup = lock_wait(&mut conn).await;
                        self.next += 1;
                        self.connections.insert(self.next, Connection { conn: Some(conn), url: url.to_string(), bridge, answers: crate::lasting(), setup, results: Results::default(), fold: None, formats: true, row_locks: true, kept: None });
                        json!({ "status": "opened", "conn": self.next, "version": version })
                    }
                    Err(failure) => failure,
                }
            }
            crate::Op::Run => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => match c.analyze(sql).await {
                    Ok(mut analysis) => {
                        // A table read whole is a note of the analysis, for the type check's hover.
                        // A plan that fails says nothing, and fails nothing.
                        if analysis.diagnostics.is_empty() && crate::plans(request) {
                            if let Ok(planned) = c.scans(&analysis).await {
                                crate::scans::note(&mut analysis, &planned.scans, "MySQL");
                            }
                        }
                        json!({ "status": "analysis", "analysis": analysis })
                    }
                    Err(failure) => failure,
                },
            },
            // A query the host runs itself (a host's own catalog query), its rows as mysql2 reads
            // them, and its failure told apart as `open`'s is: a refused login, a lost server, an error.
            crate::Op::Query => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => {
                    let params = request["params"].as_array().cloned().unwrap_or_default();
                    match answers::interpolate(sql, &params) {
                        None => json!({ "status": "error", "message": format!("cannot write {params:?} into the query") }),
                        Some(text) => match c.query(text).await {
                            Ok(rows) => json!({ "status": "rows", "rows": rows }),
                            Err(failure) => failure,
                        },
                    }
                }
            },
            // The schema's fingerprint, as every host reads it ([`schema`]).
            crate::Op::Schema => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => match c.schema().await {
                    Ok(schema) => schema.answer(),
                    Err(failure) => failure,
                },
            },
            // The schema changed: what the engine was told about the old one is stale.
            crate::Op::Forget => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => {
                    c.answers.clear();
                    json!({ "status": "ok" })
                }
            },
            crate::Op::Close => {
                if let Some(c) = self.connections.remove(&id) {
                    if let Some(conn) = c.conn {
                        let _ = conn.disconnect().await;
                    }
                }
                json!({ "status": "ok" })
            }
            // Postgres's alone.
            crate::Op::Describe => return None,
        })
    }
}

/// A query's rows, each value as mysql2 reads it (`crate::clients::mysql_async::decoded`).
async fn rows(conn: &mut Conn, text: String) -> mysql_async::Result<Vec<Vec<Value>>> {
    let mut result = conn.query_iter(text).await?;
    let types: Vec<u8> = result.columns_ref().iter().map(|c| c.column_type() as u8).collect();
    let mut rows = Vec::new();
    while let Some(row) = result.next().await? {
        rows.push(row.unwrap().into_iter().zip(&types).map(|(value, code)| answers::decoded(value, *code)).collect());
    }
    Ok(rows)
}

/// Runs [`LOCK_WAIT`] on a connection that analyzes, and says whether the server took it. A server
/// that refuses it is analyzed as before, under its own setting.
pub async fn bound_lock_wait(conn: &mut Conn) -> bool {
    conn.query_drop(LOCK_WAIT).await.is_ok()
}

/// [`LOCK_WAIT`] run on a new connection, and kept as what a connection that replaces it runs, where
/// the server took it.
async fn lock_wait(conn: &mut Conn) -> Option<String> {
    bound_lock_wait(conn).await.then(|| LOCK_WAIT.to_string())
}

fn closed(id: u64) -> Value {
    json!({ "status": "unreachable", "message": format!("connection {id} is closed") })
}

/// A connection to the MySQL server a URL names, refused where the server is MariaDB. Where the URL
/// is the host's bridge to a Unix socket (src/host-url.ts), the login carries the bridge's `token`
/// as a connection attribute, which is how the bridge knows it from any other local process's.
async fn connect(url: &str, bridge: Option<&str>) -> Result<(Conn, String), Value> {
    let mut opts = parse(url).map_err(|message| json!({ "status": "error", "message": message }))?;
    if let Some(token) = bridge {
        opts = OptsBuilder::from_opts(opts).connect_attribute(BRIDGE_ATTRIBUTE, token).into();
    }
    let mut conn = match tokio::time::timeout(CONNECT_TIMEOUT, Conn::new(opts)).await {
        Err(_) => return Err(json!({ "status": "unreachable", "message": "no answer within 10 seconds" })),
        Ok(Err(e)) => return Err(failure(&e)),
        Ok(Ok(conn)) => conn,
    };
    // Under a limit of its own, which a `sql_select_limit` of 0 leaves.
    let version: Option<String> = conn.query_first("select version() limit 1").await.map_err(|e| failure(&e))?;
    if let Some(server) = mariadb(version.as_deref().unwrap_or_default()) {
        let _ = conn.disconnect().await;
        return Err(json!({ "status": "notMysql", "server": server }));
    }
    // Everything read over the connection is read as utf8mb4, which the login asks for. A server's
    // `init_connect` can set another character set after it, or none, NULL: a plan then carries a
    // literal in its column's own set (in utf8mb3 too, which a plan is written in), and a name that
    // isn't ASCII reads as another, or ends the process where mysql_async reads it as a `String`. A
    // server that doesn't say is read as before. And every row is read, whatever `sql_select_limit`
    // the server starts a session with, which cuts a read of the catalog short with no error.
    if let Some((results, limit)) = answers::own(&mut conn).await {
        if results.as_deref() != Some("utf8mb4") {
            let _ = answers::set(&mut conn, [("character_set_results", "utf8mb4")]).await;
        }
        if limit.is_some() {
            let _ = answers::set(&mut conn, [("sql_select_limit", answers::NO_LIMIT)]).await;
        }
    }
    Ok((conn, version.unwrap_or_default()))
}

/// The server a `version()` names where it is MariaDB, as src/connection.ts's `notMysql` reads it.
fn mariadb(version: &str) -> Option<String> {
    let lower = version.to_ascii_lowercase();
    if !lower.contains("mariadb") {
        return None;
    }
    let digits = version.strip_prefix("5.5.5-").unwrap_or(version);
    let number: String = digits.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let number = number.trim_end_matches('.');
    Some(if number.is_empty() { "MariaDB".to_string() } else { format!("MariaDB {number}") })
}

/// Where a MySQL URL connects, as this engine reads it: the socket, the host and port, the user and
/// the database, which a test holds the names of a cache's entries to, as [`super::postgres::target`].
#[doc(hidden)]
pub fn target(url: &str) -> Result<String, String> {
    let opts = parse(url)?;
    Ok(format!("{:?} {} {} {:?} {:?}", opts.socket(), opts.ip_or_hostname(), opts.tcp_port(), opts.user(), opts.db_name()))
}

/// The URL as mysql_async's options. The TLS settings mysql2 projects write are read here: mysql2's
/// `ssl` (`true`, or JSON with `rejectUnauthorized`, `ca`, `cert` and `key`, each certificate and
/// key as PEM text), MySQL's own `ssl-mode`, and `sslaccept`; mysql2's `socketPath` is the socket.
/// Every other parameter is mysql2's alone and is left out. The certificates are checked against
/// the roots mysql_async carries (Mozilla's), those `NODE_EXTRA_CA_CERTS` names, and the `ca` the
/// URL gives.
fn parse(url: &str) -> Result<Opts, String> {
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    // A `mariadb://` URL, the one spelling the mariadb driver takes, names a MySQL server like any other.
    let respelled = base.get(..8).filter(|scheme| scheme.eq_ignore_ascii_case("mariadb:")).map(|_| format!("mysql:{}", &base[8..]));
    let base = respelled.as_deref().unwrap_or(base);
    // None: no TLS. Some((chain, name)): TLS, checking the certificate chain and the host name or not.
    let mut tls: Option<(bool, bool)> = None;
    let mut socket = None;
    // mysql_async's certificate type is private to it: each is made by its `From`, as `with_root_certs` takes it.
    let (mut roots, mut identity) = (Vec::new(), None::<ClientIdentity>);
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        // A name is read decoded, as mysql2 reads the URL's parameters.
        let (key, value) = (crate::decode(key), crate::decode(value));
        match key.as_str() {
            "ssl" => {
                tls = match value.trim() {
                    "" | "false" | "0" => None,
                    json if json.starts_with('{') => {
                        // The ssl parameter can contain a private key.
                        let ssl: Value = serde_json::from_str(json).map_err(|e| format!("ssl is not JSON: {e}"))?;
                        let reject = ssl["rejectUnauthorized"].as_bool().unwrap_or(true);
                        let pem = |key: &str| match &ssl[key] {
                            Value::String(text) => vec![text.clone()],
                            Value::Array(items) => items.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
                            _ => vec![],
                        };
                        roots.extend(pem("ca").into_iter().map(|text| text.into_bytes().into()));
                        identity = match (pem("cert").concat(), pem("key").concat()) {
                            (cert, key) if cert.is_empty() && key.is_empty() => None,
                            (cert, key) if !cert.is_empty() && !key.is_empty() => Some(ClientIdentity::new(cert.into_bytes().into(), key.into_bytes().into())),
                            _ => return Err("ssl's cert and key name a client certificate together: give both".to_string()),
                        };
                        Some((reject, reject))
                    }
                    "true" | "1" => Some((true, true)),
                    // mysql2's profiles carry their own certificates, which this engine does not.
                    _ => return Err("This engine does not carry mysql2's certificate profiles: write ssl={\"rejectUnauthorized\":true} and name the profile's certificates in NODE_EXTRA_CA_CERTS".into()),
                }
            }
            "ssl-mode" | "sslmode" | "ssl_mode" => {
                tls = match value.to_ascii_uppercase().replace('-', "_").as_str() {
                    // A server without TLS answers PREFERRED in plain text, which mysql_async cannot
                    // fall back to once TLS is asked for: as mysql2, which reads no `ssl-mode`, it
                    // connects without.
                    "DISABLED" | "DISABLE" | "PREFERRED" | "PREFER" => None,
                    "REQUIRED" | "REQUIRE" => Some((false, false)),
                    "VERIFY_CA" => Some((true, false)),
                    "VERIFY_IDENTITY" | "VERIFY_FULL" => Some((true, true)),
                    other => return Err(format!("ssl-mode={other} is none of DISABLED, PREFERRED, REQUIRED, VERIFY_CA and VERIFY_IDENTITY")),
                }
            }
            "sslaccept" => tls = Some(if value == "accept_invalid_certs" { (false, false) } else { (true, true) }),
            "socketPath" | "socket" => socket = Some(value),
            _ => {}
        }
    }
    // WASI has sockets for TCP and UDP alone: a Unix socket is opened by the host, which bridges it
    // over TCP (src/host-url.ts), so one that reaches the component is refused by name.
    #[cfg(target_family = "wasm")]
    if let Some(path) = &socket {
        return Err(format!("socketPath={path} is a Unix socket, which this engine cannot open: connect over TCP"));
    }
    // A socket's connection never leaves the machine, and mysql_async loses the handshake when it
    // starts TLS on one ("Packets out of sync"): a socket connects without TLS, whatever the URL
    // asks, as libpq does over a Postgres socket.
    if socket.is_some() {
        tls = None;
    }
    let opts = Opts::from_url(base).map_err(|e| format!("cannot read the URL: {e}"))?;
    // The two settings mysql_async otherwise asks the server for on every connection, as the server's
    // defaults: a connection then sends nothing before the engine's own statements.
    let mut builder = OptsBuilder::from_opts(opts).socket(socket).prefer_socket(false).max_allowed_packet(Some(64 << 20)).wait_timeout(Some(28_800));
    if let Some((chain, name)) = tls {
        if let Some(file) = std::env::var("NODE_EXTRA_CA_CERTS").ok().filter(|f| !f.is_empty()) {
            roots.push(std::path::PathBuf::from(file).into());
        }
        builder = builder.ssl_opts(SslOpts::default().with_danger_accept_invalid_certs(!chain).with_danger_skip_domain_validation(!name).with_root_certs(roots).with_client_identity(identity));
    }
    Ok(builder.into())
}

/// What a failed call means to the host: a refused login, a server that cannot be reached (no
/// answer, or a connection the driver lost), a TLS handshake that failed (a setting to fix), or the
/// server's error for what it was asked.
fn failure(e: &mysql_async::Error) -> Value {
    match e {
        e if matches!(e, mysql_async::Error::Io(mysql_async::IoError::Tls(_))) || crate::tls::failed(e) => json!({ "status": "error", "message": e.to_string() }),
        mysql_async::Error::Server(s) if s.code == ACCESS_DENIED => json!({ "status": "refused", "message": s.message, "code": "ER_ACCESS_DENIED_ERROR" }),
        mysql_async::Error::Server(s) => json!({ "status": "error", "message": s.message, "code": s.code.to_string() }),
        mysql_async::Error::Url(u) => json!({ "status": "error", "message": u.to_string() }),
        other => json!({ "status": "unreachable", "message": other.to_string() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mariadb_is_named_as_the_type_check_names_it() {
        assert_eq!(mariadb("8.4.6").as_deref(), None);
        assert_eq!(mariadb("5.5.5-10.11.6-MariaDB-0+deb12u1").as_deref(), Some("MariaDB 10.11.6"));
        assert_eq!(mariadb("11.4.2-MariaDB").as_deref(), Some("MariaDB 11.4.2"));
    }

    #[test]
    fn a_mariadb_url_is_read_as_a_mysql_one() {
        let opts = parse("mariadb://app:secret@db.example:3307/shop").expect("a mariadb:// URL");
        assert_eq!((opts.ip_or_hostname(), opts.tcp_port(), opts.user(), opts.db_name()), ("db.example", 3307, Some("app"), Some("shop")));
        assert_eq!(parse("MariaDB://app@db.example/shop").expect("a scheme in any case").ip_or_hostname(), "db.example");
        assert!(parse("mariadbs://db.example/shop").is_err());
    }

    #[test]
    fn the_tls_settings_mysql2_projects_write_are_read() {
        let tls = |url: &str| parse(url).unwrap().ssl_opts().map(|s| (s.accept_invalid_certs(), s.skip_domain_validation()));
        assert_eq!(tls("mysql://root@h:3306/app"), None);
        assert_eq!(tls(r#"mysql://root@h/app?ssl={"rejectUnauthorized":true}"#), Some((false, false)));
        assert_eq!(tls("mysql://root@h/app?ssl=%7B%22rejectUnauthorized%22%3Afalse%7D"), Some((true, true)));
        assert_eq!(tls("mysql://root@h/app?ssl-mode=VERIFY_CA"), Some((false, true)));
        assert_eq!(tls("mysql://root@h/app?ssl-mode=REQUIRED"), Some((true, true)));
        assert_eq!(tls("mysql://root@h/app?ssl-mode=PREFERRED"), None);
        assert_eq!(tls("mysql://root@h/app?sslaccept=strict"), Some((false, false)));
        assert_eq!(tls("mysql://root@h/app?ssl=true"), Some((false, false)));
        assert!(parse("mysql://root@h/app?ssl-mode=sometimes").is_err());
        assert!(parse("mysql://root@h/app?charset=utf8mb4&ssl=Amazon%20RDS").unwrap_err().contains("NODE_EXTRA_CA_CERTS"));
    }

    #[test]
    fn an_invalid_ssl_setting_is_not_quoted_in_an_error() {
        for ssl in [r#"{"key":"private-marker""#, "private-marker"] {
            let error = parse(&format!("mysql://root@h/app?ssl={ssl}")).unwrap_err();
            assert!(error.contains("ssl"));
            assert!(!error.contains("private-marker"));
        }
    }

    #[test]
    fn the_certificates_ssl_gives_are_presented_and_trusted() {
        let pem = "-----BEGIN CERTIFICATE-----\\nMIIB\\n-----END CERTIFICATE-----";
        let opts = parse(&format!(r#"mysql://root@h/app?ssl={{"ca":"{pem}","cert":"{pem}","key":"k"}}"#)).unwrap();
        let ssl = opts.ssl_opts().unwrap();
        assert_eq!(ssl.root_certs().len(), 1);
        assert!(ssl.client_identity().is_some());
        assert!(parse(r#"mysql://root@h/app?ssl={"cert":"c"}"#).is_err());
    }

    #[test]
    fn a_socket_connects_without_tls_whatever_the_url_asks() {
        for url in [
            "mysql://root@localhost/app?socket=/tmp/mysql.sock&ssl=true",
            "mysql://root@localhost/app?socketPath=%2Ftmp%2Fmysql.sock&ssl-mode=REQUIRED",
            r#"mysql://root@localhost/app?ssl={"rejectUnauthorized":true}&socketPath=/tmp/mysql.sock"#,
            // A parameter's name read decoded, as mysql2 reads it.
            "mysql://root@localhost/app?%73ocketPath=/tmp/mysql.sock",
        ] {
            let opts = parse(url).unwrap();
            assert_eq!(opts.socket(), Some("/tmp/mysql.sock"), "{url}");
            assert!(opts.ssl_opts().is_none(), "{url}");
        }
        assert!(parse("mysql://root@localhost/app?ssl=true").unwrap().ssl_opts().is_some());
        // A + in the path is a space, as mysql2 reads a URL's parameters.
        assert_eq!(parse("mysql://root@localhost/app?socketPath=/tmp/a+b.sock").unwrap().socket(), Some("/tmp/a b.sock"));
    }

    /// Text in a set whose JSON writer the engine refuses, which a prepare names only where the
    /// session has no `character_set_results`.
    fn wide(alias: &str) -> String {
        format!("select json_object('v', convert('a' using ucs2)) as {alias}")
    }

    /// Analyzes [`wide`] text, and says whether the session had no `character_set_results` for it.
    async fn held(connection: &mut Connection, alias: &str) -> bool {
        let analysis = connection.analyze(&wide(alias)).await.expect("analyzed");
        analysis.diagnostics.iter().any(|d| d.message.contains("UTF-16"))
    }

    /// The session's `character_set_results` and number, as a query of the host's reads them.
    async fn session(connection: &mut Connection) -> (Value, Value) {
        let mut row = connection.query("select @@session.character_set_results, connection_id()".to_string()).await.expect("rows").remove(0);
        (row.remove(0), row.remove(0))
    }

    /// A count the server keeps of the session's own statements.
    async fn count(connection: &mut Connection, status: &str) -> u64 {
        let (_, n): (String, u64) = connection.conn.as_mut().expect(OPEN).query_first(format!("show session status like '{status}'")).await.unwrap().expect("a count");
        n
    }

    /// A port the test server is reached through, which takes the first letter off each statement
    /// that holds `refused`, for the server to refuse, and answers nothing more on a connection once
    /// it is sent a statement that holds `stalled`. Each packet is looked at whole, by itself: a read
    /// can hold several, as a statement's close and the request after it, or part of one. The URL
    /// keeps a lent connection on TCP, which mysql_async otherwise leaves for the server's socket.
    async fn relay(base: &str, refused: Option<&'static str>, stalled: Option<&'static str>) -> String {
        relay_into(base, refused, stalled, Sent::default()).await
    }

    /// The text statements a relay's connections sent, in order, each as the client wrote it.
    type Sent = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    /// [`relay`], which writes each text statement its connections send into `sent`.
    async fn relay_into(base: &str, refused: Option<&'static str>, stalled: Option<&'static str>, log: Sent) -> String {
        relay_logging(base, refused, stalled, log, Sent::default()).await
    }

    /// [`relay_into`], which writes the text of each statement its connections prepare into `prepares`.
    async fn relay_logging(base: &str, refused: Option<&'static str>, stalled: Option<&'static str>, log: Sent, prepares: Sent) -> String {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::{TcpListener, TcpStream};
        fn holds(bytes: &[u8], text: Option<&str>) -> bool {
            text.is_some_and(|text| bytes.windows(text.len()).any(|w| w == text.as_bytes()))
        }
        let (login, server) = base.trim_end_matches('/').rsplit_once('@').expect("a user in the URL");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("{login}@{}?prefer_socket=false", listener.local_addr().unwrap());
        let server = server.to_string();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (mut sent, mut answers) = client.into_split();
                let (mut answered, mut asks) = TcpStream::connect(&server).await.expect("the test server").into_split();
                let silent = std::sync::Arc::new(AtomicBool::new(false));
                let silenced = silent.clone();
                let (log, prepares) = (log.clone(), prepares.clone());
                tokio::spawn(async move {
                    let (mut bytes, mut pending) = (vec![0; 1 << 16], Vec::new());
                    while let Ok(n @ 1..) = sent.read(&mut bytes).await {
                        pending.extend_from_slice(&bytes[..n]);
                        // A packet's length and its number, then the command and the text.
                        while let Some(end) = pending.get(..3).map(|head| 4 + (usize::from(head[0]) | usize::from(head[1]) << 8 | usize::from(head[2]) << 16)).filter(|&end| end <= pending.len()) {
                            let mut packet: Vec<u8> = pending.drain(..end).collect();
                            // COM_QUERY: a text statement.
                            if packet.len() > 5 && packet[4] == 0x03 {
                                log.lock().unwrap().push(String::from_utf8_lossy(&packet[5..]).into_owned());
                            }
                            // COM_STMT_PREPARE.
                            if packet.len() > 5 && packet[4] == 0x16 {
                                prepares.lock().unwrap().push(String::from_utf8_lossy(&packet[5..]).into_owned());
                            }
                            if packet.len() > 5 && holds(&packet[5..], refused) {
                                packet[5] = b'x';
                            }
                            if holds(&packet[4..], stalled) {
                                silenced.store(true, SeqCst);
                            }
                            if asks.write_all(&packet).await.is_err() {
                                return;
                            }
                        }
                    }
                });
                tokio::spawn(async move {
                    let mut bytes = vec![0; 1 << 16];
                    while let Ok(n @ 1..) = answered.read(&mut bytes).await {
                        if !silent.load(SeqCst) && answers.write_all(&bytes[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        url
    }

    /// Runs `test` with the URL of the server `REYLO_TEST_MYSQL` names, where it names one.
    fn live<F: std::future::Future<Output = ()>>(test: impl FnOnce(String) -> F) {
        let Ok(base) = std::env::var("REYLO_TEST_MYSQL") else {
            eprintln!("skipped: REYLO_TEST_MYSQL is not set");
            return;
        };
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(test(base))
    }

    /// `character_set_results` is set once for the analyses of a session and the schema's fingerprint
    /// read between them, which is ASCII, so the same in every set, and a query of the host's meets
    /// what the session had, which it may change.
    #[test]
    fn analyses_hold_the_character_set_results_a_host_query_finds_as_it_left_them() {
        live(|base| async move {
            let mut connection = Session::open(&base).await.expect("the test server").connection;
            let text = "select convert('é' using latin1)";
            let mut read = Vec::new();
            for (own, sets) in [("utf8mb4", 1), ("latin1", 1), ("NULL", 0)] {
                connection.query(format!("set session character_set_results = {own}")).await.expect("set");
                let was = session(&mut connection).await;
                let before = connection.query(text.to_string()).await.expect("rows");
                let ran = count(&mut connection, "Com_set_option").await;
                assert!(held(&mut connection, &format!("{own}_a")).await);
                assert!(held(&mut connection, &format!("{own}_b")).await);
                let schema = connection.rows(crate::engines::mysql::schema_fingerprint::QUERY.to_string(), false).await.expect("the schema");
                assert!(schema.iter().flatten().all(|v| v.as_str().is_some_and(str::is_ascii)), "{own}: {schema:?}");
                assert!(held(&mut connection, &format!("{own}_c")).await);
                assert_eq!(count(&mut connection, "Com_set_option").await - ran, sets, "{own}");
                // A statement analyzed before asks the server nothing: the one counted is the count.
                let asked = count(&mut connection, "Questions").await;
                assert!(held(&mut connection, &format!("{own}_c")).await);
                assert_eq!(count(&mut connection, "Questions").await - asked, 1, "{own}");
                assert_eq!(connection.query(text.to_string()).await.expect("rows"), before, "{own}");
                assert_eq!(session(&mut connection).await, was, "{own}");
                read.push((was.0, before));
            }
            assert_eq!(read, [(json!("utf8mb4"), vec![vec![json!("é")]]), (json!("latin1"), vec![vec![json!("\u{fffd}")]]), (Value::Null, vec![vec![json!("\u{fffd}")]])]);
        });
    }

    /// A text with a colon in a string, a quoted name or a comment is prepared once, byte for byte
    /// as it is written.
    #[test]
    fn a_statement_with_a_colon_is_prepared_as_it_is_written() {
        live(|base| async move {
            let prepares = Sent::default();
            let mut conn = Conn::from_url(relay_logging(&base, None, None, Sent::default(), prepares.clone()).await).await.expect("the test server");
            for sql in [
                "select 'urn:example'",
                r#"select cast('{"a:b": "c:d"}' as json) as j, ? as p"#,
                r#"select j->>'$."a:b"' from (select json_object('a:b', '10:30') as j) t where j <> ?"#,
                "select 3 - 1 as `g:sale_price`, ? as `é:b`",
                "select ? -- see a:b\n as n",
                "/* a:b */ select /* it's c:d */ ?;\n",
                "select @n := ?",
            ] {
                prepares.lock().unwrap().clear();
                let prepared = answers::prepare(&mut conn, sql).await;
                assert!(matches!(&prepared, Ok(Some(_))), "{sql}: {prepared:?}");
                assert_eq!(*prepares.lock().unwrap(), [sql]);
            }
            conn.disconnect().await.unwrap();
        });
    }

    /// A `:name` as code is no MySQL. Where the client refuses the text, or the server can't parse the
    /// `?` the client sends in its place, the error is the server's, of the text as it is written, and
    /// a later statement is analyzed over the same session.
    #[test]
    fn a_name_the_client_takes_is_refused_by_the_server_and_the_next_statement_is_analyzed() {
        live(|base| async move {
            let mut connection = Session::open(&base).await.expect("the test server").connection;
            let was = session(&mut connection).await;
            for (sql, near) in [("insert into t values ::rows(?)", "::rows(?)"), ("insert into t values ::rows(1)", "::rows(1)"), ("select ?, :a", ":a")] {
                let prepared = answers::prepare(connection.conn.as_mut().expect(OPEN), sql).await;
                let Err(mysql_async::Error::Server(e)) = &prepared else { panic!("{sql}: {prepared:?}") };
                assert!(e.code == 1064 && e.message.ends_with(&format!(" near '{near}' at line 1")), "{sql}: {e}");
                next(&mut connection).await;
            }
            for (sql, start, near) in [("select ::rows(:a), :b", 7, "::rows(?), ?"), ("select ::rows(1)", 7, "::rows(1)"), ("select 1 a “x”", 11, "“x”")] {
                let refused = refusal(&mut connection, sql).await;
                assert_eq!((refused.server_code.as_deref(), refused.start), (Some("1064"), start), "{sql}");
                assert!(refused.message.ends_with(&format!(" near '{near}' at line 1 (ER_PARSE_ERROR)")), "{sql}: {}", refused.message);
                assert!(sql.is_char_boundary(refused.start + refused.length), "{sql}: {}", refused.length);
                next(&mut connection).await;
            }
            assert_eq!(session(&mut connection).await, was);
        });
    }

    /// The one diagnostic of a statement refused.
    async fn refusal(connection: &mut Connection, sql: &str) -> reylo_engine_core::api::Diagnostic {
        let mut analysis = connection.analyze(sql).await.expect(sql);
        assert_eq!(analysis.diagnostics.len(), 1, "{sql}: {:?}", analysis.diagnostics);
        analysis.diagnostics.remove(0)
    }

    /// A statement analyzed after one refused.
    async fn next(connection: &mut Connection) {
        let analysis = connection.analyze("select cast(:a as signed) as a").await.expect("analyzed");
        assert!(analysis.diagnostics.is_empty() && analysis.params.len() == 1, "{:?}", analysis.diagnostics);
    }

    /// A quoted name the client takes for code after a `-`, beside a placeholder, is refused with the
    /// space that has it read as MySQL reads it, and with the space it is typed.
    #[test]
    fn a_quote_the_client_skips_is_refused_with_the_space_to_write() {
        live(|base| async move {
            let db = format!("reylo_skipped_{}", std::process::id());
            let mut admin = open(&base).await.expect("the test server").0;
            for sql in [format!("drop database if exists {db}"), format!("create database {db}"), format!("create table {db}.products (id int primary key, price int not null, discount int not null)")] {
                admin.query_drop(sql).await.unwrap();
            }
            let mut connection = Session::open(&base).await.expect("the test server").connection;
            let refused = refusal(&mut connection, &format!("select `price`-`discount` as `g:sale_price` from {db}.products where id = :id")).await;
            assert!(refused.server_code.is_none() && refused.message.contains("put a space between a - or / and the quote after it"), "{}", refused.message);
            next(&mut connection).await;
            let analysis = connection.analyze(&format!("select `price` - `discount` as `g:sale_price` from {db}.products where id = :id")).await.expect("analyzed");
            assert!(analysis.diagnostics.is_empty(), "{:?}", analysis.diagnostics);
            assert_eq!(analysis.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["g:sale_price"]);
            admin.query_drop(format!("drop database {db}")).await.unwrap();
        });
    }

    /// The server's own PREPARE reads a statement the client refuses as the session does, a backslash
    /// an escape or a character of its own.
    #[test]
    fn a_statement_the_client_refuses_is_read_in_the_sessions_own_mode() {
        live(|base| async move {
            let mut conn = open(&base).await.expect("the test server").0;
            let (alone, escaping) = (r"select ?, 'a' like 'b' escape '\', 10 -'1:b'", r"select ?, 'it\'s', 10 -'1:b'");
            for (mode, read, unread) in [("NO_BACKSLASH_ESCAPES", alone, escaping), ("", escaping, alone)] {
                conn.query_drop(format!("set session sql_mode = '{mode}'")).await.unwrap();
                let prepared = answers::prepare(&mut conn, read).await;
                assert!(matches!(&prepared, Ok(None)), "{mode}: {read}: {prepared:?}");
                for (sql, near) in [(unread, "1:b''"), (r"select ?, :a, 'x\y'", r":a, 'x\y''")] {
                    let prepared = answers::prepare(&mut conn, sql).await;
                    let Err(mysql_async::Error::Server(e)) = &prepared else { panic!("{mode}: {sql}: {prepared:?}") };
                    assert!(e.code == 1064 && e.message.contains(&format!("{near} at line 1")), "{mode}: {sql}: {e}");
                }
            }
            conn.disconnect().await.unwrap();
        });
    }

    /// A `sql_select_limit` of a lent session's cuts no list the engine reads of the catalog, which
    /// would take a key's first column for the key and promise one row, or the first CHECK for them
    /// all: each statement is analyzed as over a session without one, whose limit is its own after.
    /// Nor does `set names binary`, under which a session reads a string it writes as bytes, or a
    /// collation of `utf8mb3`'s other than its default, which a server may give every session.
    #[test]
    fn a_sessions_own_settings_cut_no_answer_of_the_catalogs() {
        live(|base| async move {
            let db = format!("reylo_row_limit_{}", std::process::id());
            let mut admin = open(&base).await.expect("the test server").0;
            for sql in [
                format!("drop database if exists {db}"),
                format!("create database {db}"),
                format!("create table {db}.pairs (a int not null, b int not null, c int, size enum('s', 'm') not null, state varchar(9) not null, done int, unique (a, b), unique (c), check (a > 0), check (state <> 'done' or done is not null))"),
                format!("create table {db}.notes (id int primary key, a int not null, body text not null)"),
                format!("create view {db}.first as select a, b from {db}.pairs"),
                format!("create view {db}.second as select a, b from {db}.first"),
            ] {
                admin.query_drop(sql).await.unwrap();
            }
            let url = format!("{}/{db}?prefer_socket=false", base.trim_end_matches('/'));
            let mut analyzed = Vec::new();
            for (setting, limit) in [(None, None), (Some("sql_select_limit = 1"), Some(1)), (Some("sql_select_limit = 0"), Some(0)), (Some("collation_connection = utf8mb3_unicode_ci"), None), (Some("names binary"), None)] {
                let mut conn = Conn::from_url(&url).await.expect("the test server");
                if let Some(setting) = setting {
                    conn.query_drop(format!("set {setting}")).await.unwrap();
                }
                let mut cardinalities = Vec::new();
                for sql in [
                    "select b from pairs where a = :a",
                    "select b from pairs where a = :a and b = :b",
                    "select b from pairs where c = :c",
                    "select b from second where a = :a",
                    "select done from pairs where state = 'done'",
                    "select n.body from notes n join pairs p on p.a = n.a where n.id = :id",
                    "select d.size from (select size from pairs union all select size from pairs) d",
                    "insert into pairs values (:a, :b, :c, :size, :state, :done)",
                    "update pairs set done = :done where c = :c",
                ] {
                    let analysis = answers::analyze(&mut conn, sql, &mut Default::default()).await.expect(sql);
                    assert!(analysis.diagnostics.is_empty(), "{setting:?}: {sql}: {:?}", analysis.diagnostics);
                    cardinalities.push(analysis.cardinality.as_str());
                    analyzed.push((setting, sql, serde_json::to_value(&analysis).unwrap()));
                }
                assert_eq!(cardinalities, ["many", "at_most_one", "at_most_one", "many", "many", "many", "many", "none", "none"], "{setting:?}");
                let own: Option<u64> = conn.query_first("select @@session.sql_select_limit limit 1").await.unwrap();
                assert_eq!(own, Some(limit.unwrap_or(answers::NO_LIMIT)));
                conn.disconnect().await.unwrap();
            }
            // Under `set names binary` the server types text parameters as bytes, so their rows alone are alike.
            let (whole, others) = analyzed.split_at(analyzed.len() / 5);
            for ((setting, sql, analysis), (_, _, whole)) in others.iter().zip(whole.iter().cycle()) {
                if *setting != Some("names binary") {
                    assert_eq!(analysis, whole, "{setting:?}: {sql}");
                }
            }
            // A structured parameter's columns are read by a query of its own.
            let mut conn = Conn::from_url(&url).await.expect("the test server");
            conn.query_drop("set collation_connection = utf8mb3_unicode_ci").await.unwrap();
            let rows = answers::analyze(&mut conn, "insert into notes :notes::rows(id int not null, a int not null, body text not null)", &mut Default::default()).await.expect("an analysis");
            assert!(rows.diagnostics.is_empty(), "{:?}", rows.diagnostics);
            conn.disconnect().await.unwrap();
            admin.query_drop(format!("drop database {db}")).await.unwrap();
        });
    }

    /// The same over the program's requests, whose `run` reads a plan too.
    #[test]
    fn a_query_request_after_a_run_meets_the_sessions_own_character_set_results() {
        live(|base| async move {
            let mut program = Mysql::default();
            let opened = program.serve(&json!({ "op": "open", "url": base })).await.unwrap();
            let query = json!({ "op": "query", "conn": opened["conn"], "sql": "select convert('é' using latin1), @@session.character_set_results" });
            for _ in 0..2 {
                for (op, status) in [("run", "analysis"), ("schema", "schema")] {
                    let answer = program.serve(&json!({ "op": op, "conn": opened["conn"], "sql": "select constraint_name from information_schema.check_constraints where constraint_name = 'é'" })).await.unwrap();
                    assert_eq!(answer["status"], status, "{answer}");
                }
                assert_eq!(program.serve(&query).await.unwrap()["rows"], json!([["é", "utf8mb4"]]));
            }
        });
    }

    /// The session's own `character_set_results` that the server won't set back: the host's query
    /// fails, unrun, as each one after it does, while analyses go on.
    #[test]
    fn a_host_query_is_not_run_where_the_character_set_results_cannot_be_put_back() {
        live(|base| async move {
            let url = relay(&base, Some("set session character_set_results = latin1"), None).await;
            let mut connection = Session::open(&url).await.expect("the test server").connection;
            connection.conn.as_mut().expect(OPEN).query_drop("set character_set_results = 'latin1'").await.unwrap();
            assert!(held(&mut connection, "a").await);
            for _ in 0..2 {
                let failure = connection.query("set @ran = 1".to_string()).await.expect_err("refused");
                assert!(failure["message"].as_str().unwrap().starts_with("cannot put back the session's character_set_results: "), "{failure}");
                assert!(held(&mut connection, "b").await);
            }
            let ran: Option<Option<u64>> = connection.conn.as_mut().expect(OPEN).query_first("select @ran").await.unwrap();
            assert_eq!(ran, Some(None));
        });
    }

    /// A server that won't say what the setting is, or won't set it, is analyzed under its own, and
    /// asked again by the next analysis.
    #[test]
    fn a_refused_character_set_results_is_left_as_it_is() {
        live(|base| async move {
            for refused in ["select @@session.character_set_results", "set session character_set_results = NULL"] {
                let sent = Sent::default();
                let url = relay_into(&base, Some(refused), None, sent.clone()).await;
                let mut connection = Session::open(&url).await.expect("the test server").connection;
                for alias in ["a", "b"] {
                    let asked = || sent.lock().unwrap().iter().filter(|sql| sql.starts_with(refused)).count();
                    let before = asked();
                    assert!(!held(&mut connection, alias).await, "{refused}");
                    assert_eq!(asked() - before, 1, "{refused}");
                    let own: Option<String> = connection.conn.as_mut().expect(OPEN).query_first("select @@character_set_results").await.unwrap();
                    assert_eq!(own.as_deref(), Some("utf8mb4"), "{refused}");
                }
                assert_eq!(connection.query("select convert('é' using latin1)".to_string()).await.expect("rows"), [[json!("é")]], "{refused}");
            }
        });
    }

    /// A connection a caller lends is put back to its own `character_set_results` after an analysis
    /// that failed, here at a catalog query the server refuses: the `sql_mode` a statement with a
    /// double-quoted string is read by. One the server won't put back fails the analysis.
    #[test]
    fn a_lent_session_is_put_back_after_a_failed_analysis() {
        live(|base| async move {
            let url = relay(&base, Some("@@session.sql_mode"), None).await;
            let mut conn = Conn::from_url(&url).await.expect("the test server");
            for own in ["latin1", "NULL", "utf8mb4"] {
                conn.query_drop(format!("set character_set_results = {own}")).await.unwrap();
                let analysis = answers::analyze(&mut conn, r#"select json_object('v', convert("a" using ucs2)) as a"#, &mut Default::default()).await;
                assert!(matches!(&analysis, Err(ReplayError::Host(e)) if e.kind == HostErrorKind::Catalog), "{own}: {analysis:?}");
                let now: Option<Option<String>> = conn.query_first("select @@character_set_results").await.unwrap();
                assert_eq!(now.flatten().unwrap_or("NULL".to_string()), own);
            }
            let url = relay(&base, Some("set session character_set_results = latin1"), None).await;
            let mut conn = Conn::from_url(&url).await.expect("the test server");
            conn.query_drop("set character_set_results = 'latin1'").await.unwrap();
            let analysis = answers::analyze(&mut conn, &wide("a"), &mut Default::default()).await;
            assert!(matches!(&analysis, Err(ReplayError::Host(e)) if e.message.contains("cannot put back the session's character_set_results")), "{analysis:?}");
        });
    }

    /// A prepare left unanswered: nothing more is sent on its connection, a lent one's setting
    /// included, and an engine-owned one is replaced by one that starts from its own setting.
    #[test]
    fn nothing_more_is_asked_of_a_connection_a_prepare_left_unanswered() {
        live(|base| async move {
            let url = relay(&base, None, Some("reylo_stalled")).await;
            let stalled = "select 1 as reylo_stalled";
            let owned = async {
                let mut connection = Session::open(&url).await.expect("the test server").connection;
                assert!(held(&mut connection, "a").await);
                let first = session(&mut connection).await;
                assert!(held(&mut connection, "b").await);
                let failure = connection.analyze(stalled).await.expect_err("unanswered");
                assert!(failure["message"].as_str().unwrap().contains("did not answer"), "{failure}");
                assert!(connection.conn.is_none());
                assert!(held(&mut connection, "c").await);
                let now = session(&mut connection).await;
                assert_eq!(now.0, "utf8mb4");
                assert_ne!(now.1, first.1);
            };
            let lent = async {
                let mut conn = Conn::from_url(&url).await.expect("the test server");
                conn.query_drop("set character_set_results = latin1").await.unwrap();
                let analysis = answers::analyze(&mut conn, stalled, &mut Default::default()).await;
                assert!(matches!(&analysis, Err(ReplayError::Host(e)) if e.kind == HostErrorKind::Unanswered), "{analysis:?}");
            };
            tokio::time::timeout(Duration::from_secs(60), async { tokio::join!(owned, lent) }).await.expect("each returns past the prepare's deadline, asking nothing more of its connection");
        });
    }

    /// A connection that replaces one the server dropped starts from its own `character_set_results`,
    /// found as the analysis that needs the server reopens it, or as the host's next query does where
    /// every answer an analysis needs is kept.
    #[test]
    fn a_connection_opened_again_holds_its_own_character_set_results() {
        live(|base| async move {
            let mut other = open(&base).await.expect("the test server").0;
            let mut connection = Session::open(&base).await.expect("the test server").connection;
            let mut last = session(&mut connection).await;
            for (n, kept) in [false, true].into_iter().enumerate() {
                assert!(held(&mut connection, "kept").await, "{kept}");
                other.query_drop(format!("kill {}", last.1)).await.unwrap();
                tokio::time::sleep(Duration::from_millis(300)).await;
                assert!(held(&mut connection, if kept { "kept".to_string() } else { format!("new_{n}") }.as_str()).await, "{kept}");
                let now = session(&mut connection).await;
                assert_eq!(now.0, "utf8mb4", "{kept}");
                assert_ne!(now.1, last.1, "{kept}");
                assert!(held(&mut connection, &format!("after_{n}")).await, "{kept}");
                last = session(&mut connection).await;
                assert_eq!(last, now, "{kept}");
            }
        });
    }

    /// A plan read while `character_set_results` is held writes each literal in its own character
    /// set, and names the same tables and columns as one read in UTF-8.
    #[test]
    fn a_plan_reads_the_same_whatever_set_its_literals_come_in() {
        live(|base| async move {
            let name = format!("reylo_plan_sets_{}", std::process::id());
            let url = format!("{}/{name}", base.trim_end_matches('/'));
            let (mut admin, _) = open(&base).await.expect("the test server");
            for sql in [
                format!("drop database if exists {name}"),
                format!("create database {name}"),
                format!("create table {name}.`café` (id int primary key, `prénom` varchar(20) character set latin1, gbk varchar(20) character set gbk, sjis varchar(20) character set sjis, utf16 varchar(20) character set utf16, utf8mb4 varchar(20) character set utf8mb4, bin varbinary(20))"),
                format!("insert into {name}.`café` (id, `prénom`) values (1, 'é'), (2, 'b')"),
            ] {
                admin.query_drop(sql).await.unwrap();
            }
            let (mut plain, _) = open(&url).await.expect("the test server");
            // In the first version of explain's JSON, as a plan sets it, where the server has the
            // setting (MySQL 8.3 on).
            let _ = plain.query_drop("set session explain_json_format_version = 1").await;
            let mut connection = Session::open(&url).await.expect("the test server").connection;
            // In gbk and sjis, the second byte of these is a backslash, a backquote or a letter.
            for (column, literal) in [("prénom", "é"), ("gbk", "誠乗"), ("gbk", "俙"), ("sjis", "ソ表"), ("utf16", "é`'"), ("utf8mb4", "😀"), ("bin", "é")] {
                let sql = format!("select id from `café` where `{column}` = '{}'", literal.replace('\'', "''"));
                let analysis = connection.analyze(&sql).await.expect("analyzed");
                assert_eq!(analysis.diagnostics.len(), 0, "{sql}");
                let results: Option<Option<String>> = connection.conn.as_mut().expect(OPEN).query_first("select @@character_set_results").await.unwrap();
                assert_eq!(results, Some(None), "{sql}");
                let planned = connection.scans(&analysis).await.expect("planned");
                assert_eq!(planned.scans.iter().map(|scan| scan.message("MySQL")).collect::<Vec<_>>(), [format!("MySQL reads every row of café: no index serves its filter on {column}")], "{sql}");
                assert_eq!(planned, plan(&mut plain, &analysis, connection.fold == Some(true)).await.expect("planned"), "{sql}");
            }
            admin.query_drop(format!("drop database {name}")).await.unwrap();
        });
    }

    /// A request for a table's or a view's columns alone, asked on a session before and after
    /// statements analyzed whole there, changes no analysis, what a write may raise included, and
    /// answers the columns a whole analysis of it gives; a view whose own query calls `from_days`
    /// holds NULL where the server flags NOT NULL either way.
    #[test]
    fn a_request_for_the_columns_alone_changes_no_analysis_beside_it_on_a_session() {
        live(|base| async move {
            let name = format!("reylo_columns_{}", std::process::id());
            let url = format!("{}/{name}", base.trim_end_matches('/'));
            let (mut admin, _) = open(&base).await.expect("the test server");
            for sql in [
                format!("drop database if exists {name}"),
                format!("create database {name}"),
                format!("create table {name}.users (id int primary key, email varchar(80) not null unique comment 'Where to write', parent int, n int not null, foreign key (parent) references {name}.users (id))"),
                format!("create view {name}.days as select id, from_days(n) as d from {name}.users"),
            ] {
                admin.query_drop(sql).await.unwrap();
            }
            fn read(value: impl serde::Serialize) -> Value {
                serde_json::to_value(value).unwrap()
            }
            let probes = ["select `id`, `email`, `parent`, `n` from `users`", "select `id`, `d` from `days`"];
            let statements = ["select id, email from users where id = :id", "insert into users (id, email, n) values (:id, :email, 1)", "delete from users where id = :id", probes[0]];
            let mut fresh = Vec::new();
            for sql in probes.iter().chain(&statements) {
                fresh.push(read(Session::open(&url).await.expect("the test server").analyze(sql).await.expect("analyzed")));
            }
            let (fresh_probes, fresh_statements) = fresh.split_at(probes.len());
            assert_eq!(fresh_probes[1]["columns"][1]["nullable"], true, "{}", fresh_probes[1]);
            for columns_first in [true, false] {
                let mut session = Session::open(&url).await.expect("the test server");
                let mut columns = Vec::new();
                if columns_first {
                    for probe in probes {
                        columns.push(session.columns(probe).await.expect("the columns"));
                    }
                }
                for (sql, fresh) in statements.iter().zip(fresh_statements) {
                    assert_eq!(&read(session.analyze(sql).await.expect("analyzed")), fresh, "{sql}");
                }
                if !columns_first {
                    for probe in probes {
                        columns.push(session.columns(probe).await.expect("the columns"));
                    }
                }
                for ((probe, columns), fresh) in probes.iter().zip(columns).zip(fresh_probes) {
                    assert_eq!((read(&columns.columns), read(&columns.diagnostics)), (fresh["columns"].clone(), fresh["diagnostics"].clone()), "{probe}");
                }
            }
            admin.query_drop(format!("drop database {name}")).await.unwrap();
        });
    }

    /// The rows each statement a session holds prepared that reads `information_schema.statistics`
    /// has sent, by the statement's number, as performance_schema counts them.
    async fn index_rows(admin: &mut Conn, session: u32) -> HashMap<u64, u64> {
        let held = "select p.statement_id, p.sum_rows_sent from performance_schema.prepared_statements_instances p join performance_schema.threads t on t.thread_id = p.owner_thread_id where t.processlist_id = ? and p.sql_text like '%information\\_schema.statistics%'";
        admin.exec_map(held, (session,), |(statement, rows): (u64, u64)| (statement, rows)).await.unwrap().into_iter().collect()
    }

    /// A plan reads the catalog only where it reads a table whole by a condition an index could
    /// serve, and then the indexes of those tables alone: by each one's name in its own database,
    /// whatever the name holds, in a write too, and [`TABLES_AT_ONCE`] tables to a read.
    #[test]
    fn a_plan_reads_the_indexes_of_the_tables_it_reads_whole_alone() {
        live(|base| async move {
            let name = format!("reylo_plan_reads_{}", std::process::id());
            let other = format!("{name}_other");
            let url = format!("{}/{name}", base.trim_end_matches('/'));
            let (mut admin, _) = open(&base).await.expect("the test server");
            let mut setup = vec![format!("drop database if exists {name}"), format!("drop database if exists {other}"), format!("create database {name}"), format!("create database {other}")];
            for (db, table, columns) in [(&name, "`café`", "n varchar(20), m varchar(20), key by_n (n)"), (&name, "`we``ird`", "n varchar(20), key by_n (n)"), (&name, "`MixedCase`", "n varchar(20)"), (&name, "`Indexed`", "n varchar(20), key by_n (n)"), (&name, "`東京`", "n varchar(20), key by_n (n)"), (&other, "`café`", "n varchar(20), key by_id_n (id, n)")] {
                setup.push(format!("create table {db}.{table} (id int primary key, {columns})"));
                setup.push(format!("insert into {db}.{table} (id, n) values (1, 'a'), (2, 'b')"));
            }
            setup.push(format!("create view {name}.tokyo as select id, n from {name}.`東京` ignore index (by_n)"));
            for i in 0..70 {
                setup.push(format!("create table {name}.wide_{i} (id int primary key, n int{})", if i % 7 == 0 { ", key by_n (n)" } else { "" }));
            }
            for sql in setup {
                admin.query_drop(sql).await.unwrap();
            }
            let mut connection = Session::open(&url).await.expect("the test server").connection;
            let session = connection.conn.as_ref().expect(OPEN).id();
            let wide = (0..70).map(|i| format!("select id from wide_{i}{} where n = :n", if i % 7 == 0 { " ignore index (by_n)" } else { "" })).collect::<Vec<_>>().join(" union all ");
            let unindexed: Vec<String> = (0..70).filter(|i| i % 7 != 0).map(|i| format!("MySQL reads every row of wide_{i}: no index serves its filter on n")).collect();
            let unindexed: Vec<&str> = unindexed.iter().map(String::as_str).collect();
            let crossed = format!("select c.id from `café` c straight_join {other}.`café` o on o.n = c.m");
            // Each statement, the scans its plan reports, how many times it read the rewritten
            // statement and the indexes, and how many index rows those reads sent.
            let cases: [(&str, &[&str], u64, u64, u64); 9] = [
                ("select n from `café` where id = :id", &[], 0, 0, 0),
                ("select id from `café` ignore index (by_n) where n = :n", &[], 1, 1, 2),
                ("select id from `we``ird` ignore index (by_n) where n = :n", &[], 1, 1, 2),
                ("select id from `MixedCase` where n = :n", &["MySQL reads every row of MixedCase: no index serves its filter on n"], 1, 1, 1),
                // Found by its name in the catalog, which keeps its case, where the plan writes it in
                // lower case (`lower_case_table_names` 1 or 2).
                ("select I.id from `Indexed` I ignore index (by_n) where I.n = :n", &[], 1, 1, 2),
                // The same table's name in the session's database isn't read for the other one's.
                (&crossed, &["MySQL reads every row of café: no index serves its join on n"], 1, 1, 2),
                ("update `we``ird` ignore index (by_n) set n = :v where n = :n", &[], 1, 1, 2),
                ("delete from `MixedCase` where n = :n", &["MySQL reads every row of MixedCase: no index serves its filter on n"], 1, 1, 1),
                // Each of 70 tables' primary keys, and the ten other indexes.
                (&wide, &unindexed, 1, 2, 80),
            ];
            for (sql, scans, rewritten, reads, rows) in cases {
                let analysis = connection.analyze(sql).await.expect("analyzed");
                assert_eq!(analysis.diagnostics.len(), 0, "{sql}");
                let before = (count(&mut connection, "Com_show_warnings").await, count(&mut connection, "Com_stmt_execute").await, index_rows(&mut admin, session).await);
                let planned = connection.scans(&analysis).await.expect("planned");
                let after = (count(&mut connection, "Com_show_warnings").await, count(&mut connection, "Com_stmt_execute").await, index_rows(&mut admin, session).await);
                assert_eq!(planned.scans.iter().map(|scan| scan.message("MySQL")).collect::<Vec<_>>(), scans, "{sql}");
                assert_eq!(planned.unchecked, None, "{sql}");
                // The explain is one execute, and each read of the indexes another.
                let sent: u64 = after.2.iter().map(|(statement, rows)| rows - before.2.get(statement).copied().unwrap_or(0)).sum();
                assert_eq!((after.0 - before.0, after.1 - before.1 - 1, sent), (rewritten, reads, rows), "{sql}");
            }
            // A session whose client a server's setup left in latin1, as `init_connect` may: a view's
            // table, which the plan names, is still found by its name, and its index serves the filter.
            connection.query("set names latin1".to_string()).await.expect("set");
            let analysis = connection.analyze("select id from tokyo where n = :n").await.expect("analyzed");
            assert_eq!(connection.scans(&analysis).await.expect("planned"), crate::scans::Planned::default());
            for db in [&name, &other] {
                admin.query_drop(format!("drop database {db}")).await.unwrap();
            }
        });
    }

    /// A plan of `analysis` on `connection`, and the text statements it sent, as the relay `sent`
    /// records them, each before it forwards it.
    async fn planned_with(sent: &Sent, connection: &mut Connection, analysis: &Analysis) -> (Result<crate::scans::Planned, Value>, Vec<String>) {
        let since = sent.lock().unwrap().len();
        let planned = connection.scans(analysis).await;
        let ran = sent.lock().unwrap()[since..].to_vec();
        (planned, ran)
    }

    /// A plan waits on a lock a second at most and puts the session's `lock_wait_timeout` back,
    /// asking the server what it is only where something other than a plan may have set it since:
    /// the host's query, the editor's setup, a connection opened again, or a plan that couldn't put
    /// it back. A session waiting a second already is planned as it is.
    #[test]
    fn a_plan_asks_the_sessions_lock_wait_timeout_only_where_something_else_may_have_set_it() {
        live(|base| async move {
            let name = format!("reylo_plan_lock_wait_{}", std::process::id());
            let (mut admin, _) = open(&base).await.expect("the test server");
            for sql in [format!("drop database if exists {name}"), format!("create database {name}"), format!("create table {name}.t (id int primary key, n varchar(20))"), format!("insert into {name}.t values (1, 'a'), (2, 'b')")] {
                admin.query_drop(sql).await.unwrap();
            }
            let asked = "select @@session.lock_wait_timeout";
            // Whether a plan asked, beside `explain_json_format_version` where the server has it.
            let asking = |ran: &[String]| ran.iter().any(|s| s.starts_with(asked));
            let set = |n: u64| format!("set session lock_wait_timeout = {n}");
            // What each statement that sets `lock_wait_timeout` sets it to, apart from the version of
            // explain's JSON that a plan sets beside it on a server that answers in another.
            let writes = |ran: &[String]| ran.iter().filter_map(|s| s.strip_prefix("set session ")?.split(", ").find(|a| a.starts_with("lock_wait_timeout")).map(|a| format!("set session {a}"))).collect::<Vec<_>>();
            let number = |v: &Value| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).expect("a number");
            let sent = Sent::default();
            let url = relay_into(&base, None, None, sent.clone()).await.replacen('?', &format!("/{name}?"), 1);
            let mut session = Session::open(&url).await.expect("the test server");
            let analysis = session.analyze("select id from t where n = :n").await.expect("analyzed");
            // What the host sets before the plan, whether the plan asks, and what it sets.
            for (host, asks, set_around) in [(Some(8), true, vec![set(1), set(8)]), (None, false, vec![set(1), set(8)]), (Some(7), true, vec![set(1), set(7)]), (None, false, vec![set(1), set(7)]), (Some(1), true, vec![]), (None, false, vec![])] {
                if let Some(n) = host {
                    session.query(&set(n)).await.expect("set");
                }
                let (planned, ran) = planned_with(&sent, &mut session.connection, &analysis).await;
                assert_eq!(planned.expect("planned").scans.len(), 1, "{host:?}");
                assert_eq!(asking(&ran), asks, "{host:?}: {ran:?}");
                assert_eq!(writes(&ran), set_around, "{host:?}: {ran:?}");
            }
            assert_eq!(number(&session.query(asked).await.expect("rows")[0][0]), 1);
            // The editor's setup, which a connection opened again runs too.
            session.for_an_editor(5).await.expect("set up");
            let (planned, ran) = planned_with(&sent, &mut session.connection, &analysis).await;
            planned.expect("planned");
            assert!(asking(&ran) && writes(&ran) == [set(1), set(5)], "{ran:?}");
            session.query(&set(6)).await.expect("set");
            planned_with(&sent, &mut session.connection, &analysis).await.0.expect("planned");
            // A session that starts with autocommit off, as a server's default or init_connect may
            // start one: the connection opened again runs with it on.
            session.query("set session autocommit = 0").await.expect("set");
            admin.query_drop(format!("kill {}", session.connection.conn.as_ref().expect(OPEN).id())).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            let analysis = session.analyze("select n from t where n = :n").await.expect("analyzed on a connection opened again");
            let (planned, ran) = planned_with(&sent, &mut session.connection, &analysis).await;
            assert_eq!(planned.expect("planned").scans.len(), 1);
            assert!(asking(&ran) && writes(&ran) == [set(1), set(5)], "{ran:?}");
            // With autocommit on, the plan's EXPLAIN left no metadata lock on the table: another
            // session's ALTER TABLE goes through.
            assert_eq!(number(&session.query("select @@session.autocommit").await.expect("rows")[0][0]), 1);
            admin.query_drop("set session lock_wait_timeout = 2").await.unwrap();
            admin.query_drop(format!("alter table {name}.t comment = 'planned'")).await.expect("the plan left no metadata lock");
            // A setting the server won't put back fails the plan, which leaves it at a second, and
            // the next plan asks again.
            let refusing = Sent::default();
            let url = relay_into(&base, Some("lock_wait_timeout = 9"), None, refusing.clone()).await.replacen('?', &format!("/{name}?"), 1);
            let mut refused = Session::open(&url).await.expect("the test server").connection;
            // Spelled so that the relay passes it, as it doesn't the plan's restore.
            refused.query("set session lock_wait_timeout=9".to_string()).await.expect("set");
            let analysis = refused.analyze("select id from t where n = :n").await.expect("analyzed");
            let (planned, ran) = planned_with(&refusing, &mut refused, &analysis).await;
            assert!(planned.is_err() && asking(&ran) && writes(&ran) == [set(1), set(9)], "{planned:?}: {ran:?}");
            let (planned, ran) = planned_with(&refusing, &mut refused, &analysis).await;
            assert_eq!(planned.expect("planned").scans.len(), 1);
            assert!(asking(&ran) && writes(&ran).is_empty(), "{ran:?}");
            admin.query_drop(format!("drop database {name}")).await.unwrap();
        });
    }

    /// A session that answers `explain format=json` in another version of its JSON than the first, as
    /// MySQL 9.5 and later do by default, is planned in the first, the one version that plans a single
    /// table's update and delete, and put back after: the plan asks the session's version with its
    /// `lock_wait_timeout`, sets both in one statement and puts both back in another, while nothing
    /// else may have changed them, and leaves a session in the first as it is. A server without the
    /// setting (before MySQL 8.3) answers in the first alone.
    #[test]
    fn a_plan_is_read_in_the_first_version_of_explains_json_whatever_the_session_answers_in() {
        live(|base| async move {
            let name = format!("reylo_plan_format_{}", std::process::id());
            let (mut admin, _) = open(&base).await.expect("the test server");
            if admin.query_first::<u64, _>("select @@session.explain_json_format_version").await.is_err() {
                eprintln!("skipped: the server has no explain_json_format_version");
                return;
            }
            for sql in [format!("drop database if exists {name}"), format!("create database {name}"), format!("create table {name}.t (id int primary key, n varchar(20))"), format!("insert into {name}.t values (1, 'a'), (2, 'b')")] {
                admin.query_drop(sql).await.unwrap();
            }
            let sent = Sent::default();
            let url = relay_into(&base, None, None, sent.clone()).await.replacen('?', &format!("/{name}?"), 1);
            let mut session = Session::open(&url).await.expect("the test server");
            let number = |v: &Value| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).expect("a number");
            let sets = |ran: &[String]| ran.iter().filter(|s| s.starts_with("set session")).cloned().collect::<Vec<_>>();
            let asked = |ran: &[String]| ran.iter().any(|s| s.starts_with("select @@session.lock_wait_timeout, @@session.innodb_lock_wait_timeout, @@session.explain_json_format_version"));
            // The version the host sets, and what each plan after it sets and puts back. Only the
            // first asks the session what its settings are.
            let second: &[&str] = &["set session lock_wait_timeout = 1, innodb_lock_wait_timeout = 1, explain_json_format_version = 1", "set session lock_wait_timeout = 8, innodb_lock_wait_timeout = 8, explain_json_format_version = 2"];
            let first: &[&str] = &["set session lock_wait_timeout = 1, innodb_lock_wait_timeout = 1", "set session lock_wait_timeout = 8, innodb_lock_wait_timeout = 8"];
            for (version, around) in [(2, second), (1, first), (2, second)] {
                session.query(&format!("set session explain_json_format_version = {version}, lock_wait_timeout = 8, innodb_lock_wait_timeout = 8")).await.expect("set");
                for (at, sql) in ["select id from t where n = :n", "update t set n = :v where n = :n", "delete from t where n = :n"].into_iter().enumerate() {
                    let analysis = session.analyze(sql).await.expect("analyzed");
                    let (planned, ran) = planned_with(&sent, &mut session.connection, &analysis).await;
                    let planned = planned.expect("planned");
                    assert_eq!((planned.scans.iter().map(|scan| scan.message("MySQL")).collect::<Vec<_>>(), planned.unchecked), (vec!["MySQL reads every row of t: no index serves its filter on n".to_string()], None), "{version}: {sql}");
                    assert_eq!((asked(&ran), sets(&ran)), (at == 0, around.iter().map(|s| s.to_string()).collect::<Vec<_>>()), "{version}: {sql}");
                }
                let own = session.query("select @@session.explain_json_format_version, @@session.lock_wait_timeout, @@session.innodb_lock_wait_timeout").await.expect("rows");
                assert_eq!((number(&own[0][0]), number(&own[0][1]), number(&own[0][2])), (version, 8, 8));
            }
            // A session whose settings the plan can't read isn't explained, and so has no explain
            // prepared under another version.
            let prepares = Sent::default();
            let url = relay_logging(&base, Some("select @@session.lock_wait_timeout"), None, Sent::default(), prepares.clone()).await.replacen('?', &format!("/{name}?"), 1);
            let mut session = Session::open(&url).await.expect("the test server");
            let analysis = session.analyze("select n from t where n = :n").await.expect("analyzed");
            let planned = session.connection.scans(&analysis).await.expect("planned");
            assert_eq!((planned.scans.len(), planned.unchecked.as_deref()), (0, Some(UNSET)));
            assert!(!prepares.lock().unwrap().iter().any(|sql| sql.starts_with("explain")), "{prepares:?}");
            admin.query_drop(format!("drop database {name}")).await.unwrap();
        });
    }

    /// On the server `REYLO_TEST_MYSQL` names, whose `init_connect` sets a user's results to another
    /// character set than the login asked for, or to none.
    #[test]
    fn a_name_and_a_literal_read_as_written_whatever_set_the_server_sends_results_in() {
        let Ok(base) = std::env::var("REYLO_TEST_MYSQL") else {
            eprintln!("skipped: REYLO_TEST_MYSQL is not set");
            return;
        };
        let name = format!("reylo_results_{}", std::process::id());
        let (_, server) = base.trim_end_matches('/').rsplit_once('@').expect("a user in the URL");
        let url = format!("mysql://{name}@{server}/{name}");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (mut admin, kept) = runtime.block_on(async {
            let (mut admin, _) = open(&base).await.expect("the test server");
            let kept: Option<String> = admin.query_first("select @@global.init_connect").await.unwrap().expect("a row");
            for sql in [
                format!("drop database if exists {name}"),
                format!("drop user if exists {name}@'%'"),
                format!("create database {name}"),
                format!("create table {name}.`café` (id int primary key, `prénom` varchar(20) character set latin1 not null)"),
                format!("create table {name}.`東京` (id int primary key, n varchar(20) not null)"),
                format!("create user {name}@'%'"),
                format!("grant select on {name}.* to {name}@'%'"),
            ] {
                admin.query_drop(sql).await.unwrap();
            }
            (admin, kept)
        });
        let checked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| runtime.block_on(async {
            for set in [Some("latin1"), Some("utf8mb3"), None] {
                // For this user alone: the server runs other tests' sessions meanwhile.
                let value = set.map_or("NULL".to_string(), |set| format!("'{set}'"));
                // A row limit beside it, which would cut the list of tables below to one.
                admin.query_drop(format!("set global init_connect = \"set character_set_results = if(user() like '{name}@%', {value}, @@character_set_results), sql_select_limit = cast(if(user() like '{name}@%', 1, @@sql_select_limit) as unsigned)\"")).await.unwrap();
                let mut lent = Conn::from_url(&url).await.unwrap();
                let sent: Option<String> = lent.query_first("select @@character_set_results").await.unwrap().expect("a row");
                assert_eq!(sent.as_deref(), set);
                lent.disconnect().await.unwrap();

                let mut session = Session::open(&url).await.expect("the test server");
                let analysis = session.analyze("select `prénom` from `café` where `prénom` = 'é'").await.expect("analyzed");
                let planned = session.scans(&analysis).await.expect("planned");
                assert_eq!(planned.unchecked, None);
                assert_eq!(planned.scans.iter().map(|scan| scan.message("MySQL")).collect::<Vec<_>>(), ["MySQL reads every row of café: no index serves its filter on prénom"]);
                assert_eq!(session.query("select table_name from information_schema.tables where table_schema = database() order by table_name").await.expect("rows"), [[json!("café")], [json!("東京")]]);
            }
            // A session the host sets itself, once the connection is open, to a set that holds a name
            // as other text (é in latin1) or can't hold it (東京): the plan reads each as written, and
            // the setting is the host's after it.
            let mut session = Session::open(&url).await.expect("the test server");
            for set in [None, Some("latin1"), Some("utf8mb3")] {
                session.query(&format!("set session character_set_results = {}", set.unwrap_or("NULL"))).await.expect("set");
                for (sql, scanned) in [("select `prénom` from `café` where `prénom` = 'é'", "café: no index serves its filter on prénom"), ("select id from `東京` where n = 'a'", "東京: no index serves its filter on n")] {
                    let analysis = session.analyze(sql).await.expect("analyzed");
                    let planned = session.scans(&analysis).await.expect("planned");
                    let messages: Vec<String> = planned.scans.iter().map(|scan| scan.message("MySQL")).collect();
                    assert_eq!((messages, planned.unchecked), (vec![format!("MySQL reads every row of {scanned}")], None), "{set:?}");
                    assert_eq!(session.query("select @@session.character_set_results").await.expect("rows"), [[set.map_or(Value::Null, |set| json!(set))]]);
                }
            }
        })));
        // The server's own `init_connect` back, whatever the checks did, and their failure kept.
        runtime.block_on(async {
            let _ = admin.exec_drop("set global init_connect = ?", (kept.unwrap_or_default(),)).await;
            for sql in [format!("drop user {name}@'%'"), format!("drop database {name}")] {
                let _ = admin.query_drop(sql).await;
            }
        });
        if let Err(panic) = checked {
            std::panic::resume_unwind(panic);
        }
    }
}
