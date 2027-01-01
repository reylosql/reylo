//! The Postgres program: connections over tokio-postgres, opened from a libpq URL alone (libpq's
//! `PGHOST`, `PGPASSWORD` and the rest are never read, since each driver reads its own set of them
//! its own way), with TLS as its `sslmode`,
//! `sslrootcert`, `sslcert` and `sslkey` ask (crate::tls), and each statement analyzed over one by
//! the replay loop of `reylo-engine`, which keeps the connection's answers between statements. A
//! connection the server closed while it sat idle (a restart, an idle timeout) is opened again for
//! the request that finds it closed.

use crate::tls::{self, Check};
use crate::scans::{Finding, PgCatalog, Planned, Report, Scope};
use crate::{Failure, Program};
use crate::clients::tokio_postgres::{self as answers, Describe, Prepared};
use crate::{AnswerCache, HostError, HostErrorKind as Kind, ReplayError};
use reylo_engine_core::api::{Analysis, Column, Columns, Diagnostic};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use tokio_postgres::config::SslMode;
use tokio_postgres::{Client, Config};

/// How long a connection attempt may take, as the type check's describer allows: the type check
/// waits on it, in the editor and in CI.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// What every analysis connection runs once it opens: a `lock_timeout` as long as a connection may
/// take to open, so that a session holding a lock on a table a statement names (an `alter table`
/// left open in another client, a `vacuum full`) ends the analysis with a message rather than
/// stalling the type check until its transaction ends. Postgres's own default waits forever. A
/// shorter `lock_timeout` the session already has, from the URL's `options`, the role or the
/// database, is kept.
const LOCK_WAIT: &str = "select pg_catalog.set_config('lock_timeout', '10s', false) from pg_catalog.pg_settings where name OPERATOR(pg_catalog.=) 'lock_timeout' and (setting::pg_catalog.int8 OPERATOR(pg_catalog.=) 0 or setting::pg_catalog.int8 OPERATOR(pg_catalog.>) 10000)";

/// What every analysis connection runs after [`LOCK_WAIT`], on its own, since a server may refuse it
/// and a refusal would undo a statement sent with it: a `client_connection_check_interval` (Postgres
/// 14 and later), unless the session has one. A session retired at a lock timeout
/// ([`Driven::retire`]) may still have a describe waiting on the server behind the same lock, and a
/// backend that waits on a lock notices its client gone only by that check, so without it the
/// session keeps its server slot until that wait runs out too. A server on a platform it cannot
/// check on (Windows) refuses any value but 0, and is analyzed without it.
const DISCONNECT_CHECK: &str = "select pg_catalog.set_config('client_connection_check_interval', '100ms', false) from pg_catalog.pg_settings where name OPERATOR(pg_catalog.=) 'client_connection_check_interval' and setting::pg_catalog.int8 OPERATOR(pg_catalog.=) 0";

/// What a plan runs under ([`Driven::plan`]): a `lock_timeout` of a second, for its transaction alone,
/// where the server lists the setting, or the session's own where it is shorter. Long enough that a
/// lock held for a moment (autovacuum's truncation of a table's empty end, which it gives up for any
/// waiter) stops no plan.
const PLAN_LOCK_WAIT: &str = "select pg_catalog.set_config('lock_timeout', '1s', true) from pg_catalog.pg_settings where name OPERATOR(pg_catalog.=) 'lock_timeout' and (setting::pg_catalog.int8 OPERATOR(pg_catalog.=) 0 or setting::pg_catalog.int8 OPERATOR(pg_catalog.>) 1000); ";

/// What shows that nothing a session reads of the schema has changed, in one row ([`Driven::witness`]):
/// the snapshot of the server's transactions, which moves as any of them ends, a schema change's
/// included; the backend and the server's start, so that a session opened again, or another server,
/// is not taken for the same; the session's last read of its configuration; and the settings the
/// schema's fingerprint holds, which a pooler can hand on from another client's session. A standby,
/// whose snapshot leaves out the transactions it replays, gives none.
static WITNESS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let settings = crate::engines::postgres::schema_fingerprint::SETTINGS.map(|name| format!("pg_catalog.current_setting('{name}'::pg_catalog.text)")).join(", ");
    format!("select case when pg_catalog.pg_is_in_recovery() then null else pg_catalog.concat_ws(' ', pg_catalog.txid_current_snapshot(), pg_catalog.pg_backend_pid(), pg_catalog.pg_postmaster_start_time(), pg_catalog.pg_conf_load_time(), {settings}) end")
});

/// The reads of the schema running at which the witness may have moved before it is no longer asked
/// alone ([`Driven::schema_now`]).
const WITNESS_MOVES: u32 = 3;

/// The schema's fingerprint as a session last read it ([`Driven::schema_now`]).
struct Stood {
    schema: crate::Schema,
    /// The witness read just before it.
    witness: String,
    /// How many reads running found the witness moved since the read before.
    moved: u32,
}

impl Stood {
    /// The read of `schema`, `witness` just before it, that follows `last`.
    fn after(last: Option<&Stood>, schema: crate::Schema, witness: String) -> Stood {
        let moved = last.map_or(0, |last| if last.witness == witness { 0 } else { last.moved + 1 });
        Stood { schema, witness, moved }
    }

    /// Whether the witness is worth a round trip of its own: not on a server where something commits
    /// between every two reads, until two reads running find it unmoved.
    fn asked(&self) -> bool {
        self.moved < WITNESS_MOVES
    }
}

/// The outputs of two futures polled together, so that the requests each sends go out together.
async fn both<A: std::future::Future, B: std::future::Future>(a: A, b: B) -> (A::Output, B::Output) {
    let (mut a, mut b) = (std::pin::pin!(a), std::pin::pin!(b));
    let (mut first, mut second) = (None, None);
    std::future::poll_fn(|cx| {
        if first.is_none() {
            if let std::task::Poll::Ready(output) = std::future::Future::poll(a.as_mut(), cx) {
                first = Some(output);
            }
        }
        if second.is_none() {
            if let std::task::Poll::Ready(output) = std::future::Future::poll(b.as_mut(), cx) {
                second = Some(output);
            }
        }
        if first.is_some() && second.is_some() { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }
    })
    .await;
    (first.expect("settled"), second.expect("settled"))
}

/// The URL parameters tokio-postgres reads itself. libpq's TLS settings are read here (`sslmode`,
/// `sslrootcert`, `sslcert`, `sslkey`, `sslpassword`), and `ssl`, which node-postgres and
/// postgres.js read; any other parameter is left out, since tokio-postgres refuses a parameter it
/// does not know.
const KNOWN: &[&str] = &[
    "user", "password", "dbname", "options", "application_name", "sslnegotiation", "host", "hostaddr", "port", "connect_timeout", "tcp_user_timeout", "keepalives",
    "keepalives_idle", "keepalives_interval", "keepalives_retries", "target_session_attrs", "channel_binding", "load_balance_hosts",
];

#[derive(Default)]
pub struct Postgres {
    connections: HashMap<u64, Connection>,
    next: u64,
}

/// A client with the task that drives its connection, over which every round of an analysis runs:
/// its describes and catalog queries, its plan, the schema's fingerprint, a host's own describe or
/// query. Dropped, it closes as a client does, once what is queued on it has its answers; retired, it
/// closes at once, so that a session given up on with requests still queued (a lock timeout's) holds
/// no slot on the server while they drain.
pub struct Driven {
    client: Client,
    driver: tokio::task::AbortHandle,
    /// The session's `DateStyle` as the server reported it when the connection started, from its
    /// role, its database or the server's own setting.
    date_style: String,
    /// Whether the session is given up on ([`Driven::retire`]).
    retired: std::sync::atomic::AtomicBool,
    /// Whether the server gives no witness ([`Driven::witness`]).
    unwitnessed: std::sync::atomic::AtomicBool,
    stood: std::sync::Mutex<Option<Stood>>,
}

impl Driven {
    /// The session `started` opened on the database `url` names.
    fn new(started: Started, url: &str) -> Driven {
        let Started { client, driver, date_style, .. } = started;
        // Aurora DSQL's transactions are its own, so its snapshot shows nothing of another's.
        let unwitnessed = dsql_region_of(url).is_some();
        Driven { client, driver, date_style, retired: Default::default(), unwitnessed: unwitnessed.into(), stood: Default::default() }
    }

    /// What shows that nothing the session reads of the schema has changed ([`WITNESS`]): the same
    /// one read again says that nothing did between the two. None where the server gives none, which
    /// is then not asked again, and where the batch it was sent behind failed, which refuses it alone.
    async fn witness(&self) -> Option<String> {
        use std::sync::atomic::Ordering::Relaxed;
        if self.unwitnessed.load(Relaxed) {
            return None;
        }
        let witness = match self.client.query_typed(&WITNESS, &[]).await {
            Err(e) if e.code() == Some(&tokio_postgres::error::SqlState::IN_FAILED_SQL_TRANSACTION) => return None,
            answer => answer.ok().and_then(|rows| rows.first()?.try_get::<_, Option<String>>(0).ok().flatten()),
        };
        if witness.is_none() {
            self.unwitnessed.store(true, Relaxed);
        }
        witness
    }

    /// Closes the connection now. Every request still on it fails, and the client is closed.
    pub fn retire(&self) {
        self.retired.store(true, std::sync::atomic::Ordering::Relaxed);
        self.driver.abort();
    }

    /// Whether the session was given up on, as at a lock: nothing more is sent through it, and its
    /// caller opens another ([`open_replacement`]). The client may not read as closed yet.
    pub fn retired(&self) -> bool {
        self.retired.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// `e`, a round's failure, the session given up on where the round stopped at another session's
    /// lock: a round of describes leaves the rest queued on it behind the same lock, which would each
    /// wait it out. Every round over the session fails through here, so that a lock is met one way
    /// on every one.
    fn met(&self, e: HostError) -> HostError {
        if e.kind == Kind::Locked {
            self.retire();
        }
        e
    }

    /// The analysis of `sql` over the session, as `reylo/.cache/` keeps it whichever host writes
    /// the entry, this program for the type check or a Rust build (reylo-build), so that each reads
    /// the other's: the engine's, with the error of a session that writes dates in another style
    /// than ISO's ([`held_to_iso`]). With `prepared`, each catalog query is prepared once over
    /// this client.
    pub async fn analyze(&self, prepared: Option<&Prepared>, sql: &str, cache: &mut AnswerCache<Describe>) -> Result<Analysis, ReplayError<HostError>> {
        let analyzed = match prepared {
            Some(prepared) => answers::analyze_prepared(self, prepared, sql, cache).await,
            None => answers::analyze(self, sql, cache).await,
        };
        let mut analysis = analyzed.map_err(|e| self.met_replay(e))?;
        held_to_iso(&analysis.columns, &mut analysis.diagnostics, sql, &self.date_style);
        Ok(analysis)
    }

    /// The columns of `sql`'s result alone over the session ([`reylo_engine_core::api::Asks::Columns`]),
    /// as [`Driven::analyze`] reads its analysis with `prepared`.
    pub async fn columns(&self, prepared: &Prepared, sql: &str, cache: &mut AnswerCache<Describe>) -> Result<Columns, ReplayError<HostError>> {
        let mut columns = answers::columns_prepared(self, prepared, sql, cache).await.map_err(|e| self.met_replay(e))?;
        held_to_iso(&columns.columns, &mut columns.diagnostics, sql, &self.date_style);
        Ok(columns)
    }

    /// A replay's failure, met as [`Driven::met`] meets a round's.
    fn met_replay(&self, e: ReplayError<HostError>) -> ReplayError<HostError> {
        match e {
            ReplayError::Host(e) => ReplayError::Host(self.met(e)),
            other => other,
        }
    }

    /// The schema's fingerprint, read over the session ([`schema`]).
    pub async fn schema(&self) -> Result<crate::Schema, HostError> {
        schema(&self.client).await.map_err(|e| {
            self.met(answers::session_error(&e).unwrap_or_else(|| HostError { code: e.as_db_error().map(|d| d.code().code().to_string()), ..HostError::new(answers::catalog_kind(&e), format!("the schema fingerprint failed: {}", e.as_db_error().map_or_else(|| e.to_string(), |d| d.message().to_string()))) }))
        })
    }

    /// The fingerprint [`Driven::schema`] would read now, for Reylo's own hosts, which run nothing on
    /// the session but analyses and what [`Driven::query`] runs, never a statement over its client. The
    /// read covers the whole catalog, and a host asks after every statement it analyzes, so each goes
    /// out with a witness ahead of it in the same round trip, and while the server gives the same
    /// witness, the fingerprint read after it is the answer.
    #[doc(hidden)]
    pub async fn schema_now(&self) -> Result<crate::Schema, HostError> {
        let last = self.stood.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        if let Some(last) = last.as_ref().filter(|last| last.asked()) {
            if self.witness().await.as_ref() == Some(&last.witness) {
                return Ok(self.stands(Stood { schema: last.schema.clone(), witness: last.witness.clone(), moved: 0 }));
            }
        }
        // The witness first: a change between the two then shows as a witness moved, never as a
        // fingerprint that still stands.
        let (witness, schema) = both(self.witness(), self.schema()).await;
        let schema = schema?;
        Ok(match witness {
            Some(witness) => self.stands(Stood::after(last.as_ref(), schema, witness)),
            None => schema,
        })
    }

    /// Keeps `stood` as the session's last read, and gives its fingerprint.
    fn stands(&self, stood: Stood) -> crate::Schema {
        let schema = stood.schema.clone();
        *self.stood.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(stood);
        schema
    }

    /// A statement described over the session, as JSON ([`answers::described_json`]), for a host
    /// that reads the server's errors itself: any error the server answered that is not the
    /// session's ([`answers::session_error`]) is an answer, with its code and the character it
    /// points at.
    pub async fn describe(&self, sql: &str) -> Result<Result<Value, crate::DbError>, HostError> {
        match self.client.prepare(sql).await {
            Ok(stmt) => Ok(Ok(answers::described_json(&stmt))),
            Err(e) => match (answers::session_error(&e), e.as_db_error()) {
                (Some(host), _) => Err(self.met(host)),
                (None, Some(d)) => Ok(Err(crate::DbError {
                    message: d.message().to_string(),
                    code: Some(d.code().code().to_string()),
                    position: match d.position() {
                        Some(tokio_postgres::error::ErrorPosition::Original(p)) => Some(*p as usize),
                        _ => None,
                    },
                })),
                (None, None) => Err(answers::unanswered(&self.client, &e)),
            },
        }
    }

    /// A query's rows over the session, its statement prepared once in `prepared`, as the engine's
    /// catalog queries are. The query is the host's own, and may change what the session reads (its
    /// role, a table in a transaction it leaves open) with no witness of it, so the next
    /// [`Driven::schema_now`] reads the schema.
    pub async fn query(&self, prepared: &Prepared, sql: &str, params: &[Value]) -> Result<Result<Vec<Vec<Value>>, crate::DbError>, HostError> {
        *self.stood.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        crate::ConcurrentAnswerer::query(&answers::PreparedAnswers(&self.client, prepared), sql, params).await.map_err(|e| self.met(e))
    }

    /// The plan Postgres makes of a statement for any values of its parameters (a generic plan,
    /// which `explain execute` of a prepared statement gives on every version), with sequential
    /// scans and partition pruning off, which [`crate::scans::postgres`] reads for the tables the
    /// statement reads every row of where an index could narrow the read. `analysis` is the
    /// statement's, whose rewritten text is the one Postgres prepares. The whole plan is one batch
    /// inside a transaction it ends itself, so a transaction pooler keeps it on one session and
    /// nothing of it outlives the batch. A statement Postgres won't plan so reports none.
    ///
    /// The plan waits on a lock for a second at most ([`PLAN_LOCK_WAIT`]): the analysis's describes
    /// waited already where they had to, or were answered from what the session learned before, so
    /// a table another session holds locked stops the plan, and the lock is met as on every round. A
    /// type check, whose note the plan is, answers without it rather than wait out the session's
    /// bound; `reylo lint`, whose finding it is, says the statement wasn't checked. A server that
    /// took no `lock_timeout` when the session opened (`bounded`, [`bound_lock_wait`]), as Aurora
    /// DSQL, which waits on no lock, plans without one.
    ///
    /// With `witness`, on a server `bounded`, what shows that a catalog read before the plan still
    /// holds ([`WITNESS`]) is asked right behind the batch, a request of its own in the same round
    /// trip: a server that can't give one plans as ever, with none.
    async fn plan(&self, analysis: &Analysis, bounded: bool, witness: bool) -> Result<(Plan, Option<String>), HostError> {
        let (plans, witness) = self.explain(&[(analysis.rewritten.sql.as_str(), String::new(), analysis.rewritten.order.len())], bounded, witness).await?;
        let plan = match plans {
            Ok(plans) => plans.into_iter().next().map_or_else(|| Plan::Unread(Default::default()), Plan::Read),
            Err(message) => Plan::Unread(crate::scans::Planned { scans: Vec::new(), unchecked: Some(format!("with an error: {message}")), reads: None }),
        };
        Ok((plan, witness))
    }

    /// The plans [`Driven::plan`] makes, of each of `statements` in turn, in its one batch: each a
    /// statement's text, its parameters' types as `prepare` takes them (`(int8, text)`, or nothing
    /// for Postgres to infer them), and how many parameters it takes. A statement Postgres won't
    /// plan stops the batch, and its error is the answer, in place of the plans.
    async fn explain(&self, statements: &[(&str, String, usize)], bounded: bool, witness: bool) -> Result<(Result<Vec<Value>, String>, Option<String>), HostError> {
        let client = &self.client;
        let PlanBatch { text: batch, names } = PlanBatch::new(statements, bounded, true);
        let asked = async { if bounded && witness { self.witness().await } else { None } };
        let (rows, witness) = both(client.simple_query(&batch), asked).await;
        let rows = match rows {
            Ok(rows) => rows,
            Err(e) => {
                let failed = self.session_error(&e);
                // The batch stopped at its error inside its transaction: on a session that goes on,
                // end that, then let go of each statement it prepared, which a rollback leaves.
                if !self.retired() && !client.is_closed() {
                    let _ = client.batch_execute("rollback").await;
                    for name in &names {
                        let _ = client.batch_execute(&format!("deallocate {name}")).await;
                    }
                }
                return match failed {
                    Some(e) => Err(e),
                    None => Ok((Err(e.as_db_error().map_or_else(|| e.to_string(), |d| d.message().to_string())), None)),
                };
            }
        };
        Ok((Ok(plans_in(&rows).collect()), witness))
    }

    /// The plans of many statements, each its own batch ([`Driven::explain`]), sent without waiting on
    /// the one before, so that a distant server is waited on once for them all. Behind each batch
    /// goes a rollback of its own, which ends its transaction whether the server took the batch whole
    /// or stopped at an error in it. None for a statement with no plan to read, and whether a lock
    /// is why one has none; an error only where the session is gone.
    async fn plans(&self, statements: &[(&str, usize)], bounded: bool) -> Result<(Vec<Option<Value>>, bool), HostError> {
        let locked = std::cell::Cell::new(false);
        let one = async |sql: &str, count: usize| {
            let batch = PlanBatch::new(&[(sql, String::new(), count)], bounded, false);
            let (rows, _) = both(self.client.simple_query(&batch.text), self.client.simple_query("rollback")).await;
            match rows {
                Ok(rows) => Ok(plans_in(&rows).next()),
                Err(e) if self.client.is_closed() => Err(self.session_error(&e).unwrap_or_else(|| HostError::new(Kind::Ended, "the connection is closed"))),
                Err(e) => {
                    if e.code() == Some(&tokio_postgres::error::SqlState::LOCK_NOT_AVAILABLE) {
                        locked.set(true);
                    }
                    // What the batch prepared before its error outlives its transaction.
                    for name in &batch.names {
                        let _ = self.client.simple_query(&format!("deallocate {name}")).await;
                    }
                    Ok(None)
                }
            }
        };
        let mut asked: Vec<_> = statements.iter().map(|&(sql, count)| Box::pin(one(sql, count))).collect();
        let mut plans: Vec<Option<Result<Option<Value>, HostError>>> = statements.iter().map(|_| None).collect();
        // Each is polled in turn, so the batches are sent in order.
        std::future::poll_fn(|cx| {
            for (asked, plan) in asked.iter_mut().zip(&mut plans).filter(|(_, plan)| plan.is_none()) {
                if let std::task::Poll::Ready(answer) = std::future::Future::poll(asked.as_mut(), cx) {
                    *plan = Some(answer);
                }
            }
            if plans.iter().all(Option::is_some) { std::task::Poll::Ready(()) } else { std::task::Poll::Pending }
        })
        .await;
        drop(asked);
        Ok((plans.into_iter().flatten().collect::<Result<_, _>>()?, locked.get()))
    }

    /// The foreign keys whose checks the statement's `writes` run ([`KEYS_QUERY`]), its updates
    /// setting the columns `set` (`*` for any), or the server's reason for not saying.
    async fn keys(&self, writes: &[crate::scans::PgWrite], set: &[String]) -> Result<Result<Vec<Key>, String>, HostError> {
        let text_array = tokio_postgres::types::Type::TEXT_ARRAY;
        let bool_array = tokio_postgres::types::Type::BOOL_ARRAY;
        let schemas: Vec<&str> = writes.iter().map(|w| w.schema.as_str()).collect();
        let names: Vec<&str> = writes.iter().map(|w| w.name.as_str()).collect();
        let deletes: Vec<bool> = writes.iter().map(|w| w.deletes).collect();
        let updates: Vec<bool> = writes.iter().map(|w| w.updates).collect();
        let any: Vec<bool> = writes.iter().map(|w| w.any).collect();
        let asked = self.client.query_typed(KEYS_QUERY, &[(&schemas, text_array.clone()), (&names, text_array.clone()), (&deletes, bool_array.clone()), (&updates, bool_array.clone()), (&any, bool_array), (&set, text_array)]).await;
        match asked {
            Ok(rows) => Ok(Ok(rows.iter().map(|row| Key { references: row.get(0), table: row.get(1), columns: row.get(2), types: row.get(3), query: row.get(4), plannable: row.get(5) }).collect())),
            Err(e) => self.session_error(&e).map_or_else(|| Ok(Err(e.as_db_error().map_or_else(|| e.to_string(), |d| d.message().to_string()))), Err),
        }
    }

    /// The catalog's word on the relations plans read ([`scan_catalog`]), or the server's reason
    /// for not giving it, which leaves those plans unchecked.
    async fn plan_catalog(&self, relations: &[(String, String)]) -> Result<Result<ScanCatalog, String>, HostError> {
        match scan_catalog(&self.client, relations).await {
            Ok(catalog) => Ok(Ok(catalog)),
            Err(e) => self.session_error(&e).map_or_else(|| Ok(Err(e.to_string())), Err),
        }
    }

    /// The error of a plan's round where it is the session's, or the connection's, rather than the
    /// plan's own, met as every round meets one ([`Driven::met`]).
    fn session_error(&self, e: &tokio_postgres::Error) -> Option<HostError> {
        answers::session_error(e).or_else(|| self.client.is_closed().then(|| HostError::new(Kind::Lost, e.to_string()))).map(|e| self.met(e))
    }
}

/// How many plans are asked for at once, each of which may wait a second on a lock.
const PLANS_TOGETHER: usize = 32;

/// Each statement's reads ([`Connection::reads`]), and whether a lock left some out.
#[doc(hidden)]
pub type Reads = (Vec<Option<Vec<reylo_engine_core::types::TableRead>>>, bool);

/// One batch that plans statements ([`Driven::explain`]), and the name it prepares each under.
struct PlanBatch {
    text: String,
    names: Vec<String>,
}

impl PlanBatch {
    /// `closed` where the batch ends its transaction itself.
    fn new(statements: &[(&str, String, usize)], bounded: bool, closed: bool) -> PlanBatch {
        // A name of its own each time, so that a statement a failed batch leaves on a pooled
        // session never stops a later one from being prepared.
        static PLANS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let base = format!("reylo_scans_{}_{}", std::process::id(), PLANS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let names: Vec<String> = (0..statements.len()).map(|k| format!("{base}_{k}")).collect();
        let bound = if bounded { PLAN_LOCK_WAIT } else { "" };
        let mut text = format!("begin; {bound}set local enable_seqscan = off; set local enable_partition_pruning = off; set local plan_cache_mode = force_generic_plan;");
        for ((sql, types, count), name) in statements.iter().zip(&names) {
            let values = if *count == 0 { String::new() } else { format!("({})", vec!["null"; *count].join(", ")) };
            // The statement's text ends on a line of its own, so a `--` comment at its end ends there.
            text.push_str(&format!(" prepare {name}{types} as {sql}\n; explain (verbose, format json, costs off) execute {name}{values}; deallocate {name};"));
        }
        if closed {
            text.push_str(" rollback");
        }
        PlanBatch { text, names }
    }
}

/// The plans in a batch's answer: `explain (format json)`'s, each an array, where the setting the
/// batch opens with is a row too.
fn plans_in(rows: &[tokio_postgres::SimpleQueryMessage]) -> impl Iterator<Item = Value> + '_ {
    rows.iter().filter_map(|m| match m {
        tokio_postgres::SimpleQueryMessage::Row(row) => row.get(0).and_then(|text| serde_json::from_str::<Value>(text).ok()).filter(Value::is_array),
        _ => None,
    })
}

/// A statement's plan, as [`Driven::plan`] reads it.
enum Plan {
    /// `explain (format json)`'s answer, which [`crate::scans::postgres`] reads with the catalog.
    Read(Value),
    /// No plan to read, and what is reported in its place.
    Unread(crate::scans::Planned),
}

impl std::ops::Deref for Driven {
    type Target = Client;
    fn deref(&self) -> &Client {
        &self.client
    }
}

struct Connection {
    client: Driven,
    /// The URL it was opened from, and the token of the host's bridge to a Unix socket, to open it again.
    url: String,
    bridge: Option<String>,
    /// The engine's answers, kept between statements as the loader's session keeps them.
    answers: AnswerCache<Describe>,
    /// The catalog queries prepared over `client`, each once, emptied with `answers` and when `client` is opened again.
    prepared: Prepared,
    /// What a session of this connection runs under, set again on a connection that replaces it.
    setup: Option<String>,
}

/// The catalog the command line's plans in one window read ([`Connection::scan`]), which the plans
/// after them in the window take what they need of rather than read it again, while the witness
/// each plan reads ([`WITNESS`]) shows that nothing has committed since it was read.
#[derive(Default)]
pub struct Known {
    catalog: ScanCatalog,
    read: Vec<(String, String)>,
    witness: Option<String>,
}

impl Connection {
    fn new(client: Driven, url: &str, bridge: Option<String>, setup: Option<String>) -> Connection {
        Connection { client, url: url.to_string(), bridge, answers: AnswerCache::until_cleared(), prepared: Prepared::default(), setup }
    }

    /// The client opened again where the server closed it. The program learns of a closed
    /// connection only from the request that finds it so, since its connection's task runs only
    /// while a request does: that request is answered over the new one.
    async fn reopen(&mut self) -> Result<(), Value> {
        let started = connect(&self.url, self.bridge.as_deref()).await?;
        let client = &started.client;
        if let Some(setup) = &self.setup {
            client.batch_execute(setup).await.map_err(|e| json!({ "status": "unreachable", "message": e.to_string() }))?;
        }
        let _ = client.batch_execute(DISCONNECT_CHECK).await;
        (self.client, self.prepared) = (Driven::new(started, &self.url), Prepared::default());
        Ok(())
    }

    /// The connection opened again where a lock retired its session ([`Driven::retired`]), before a
    /// request is sent; until one opens, every request fails as the opening does, and none reaches
    /// the old one. A refusal for too many connections is asked again, as [`open_replacement`] asks it.
    async fn ready(&mut self) -> Result<(), Value> {
        if self.client.retired() {
            // What the connection learned goes with the session: a lock on a table is often a
            // change to its schema under way, which the answers kept before it miss.
            self.answers.clear();
            let mut tries = 0;
            while let Err(failure) = self.reopen().await {
                if failure["code"] != TOO_MANY_CONNECTIONS || tries == REPLACEMENT_TRIES {
                    return Err(failure);
                }
                tries += 1;
                tokio::time::sleep(REPLACEMENT_WAIT).await;
            }
        }
        Ok(())
    }

    /// One round over the connection, `ask`ed of its session: on a session opened again first where
    /// a lock retired the last, and asked once more where the server had closed it. A failure is the
    /// answer the program gives for it ([`crate::failed`]): every request the program answers over a
    /// connection runs its rounds here, so that each meets a lock, a lost server or the statement's
    /// own error the same way.
    async fn round<T>(&mut self, ask: impl AsyncFn(&Driven, &Prepared, &mut AnswerCache<Describe>) -> Result<T, ReplayError<HostError>>) -> Result<T, Value> {
        self.ready().await?;
        let mut result = ask(&self.client, &self.prepared, &mut self.answers).await;
        if matches!(&result, Err(ReplayError::Host(e)) if !self.client.retired() && (self.client.is_closed() || e.kind == Kind::Ended)) {
            self.reopen().await?;
            result = ask(&self.client, &self.prepared, &mut self.answers).await;
        }
        result.map_err(|e| crate::failed(&e, self.client.is_closed()))
    }

    /// The analysis of one statement over the connection ([`Driven::analyze`]).
    async fn analyze(&mut self, sql: &str) -> Result<Analysis, Value> {
        self.round(async |client, prepared, answers| client.analyze(Some(prepared), sql, answers).await).await
    }

    /// The columns of one statement's result alone over the connection ([`Driven::columns`]).
    async fn columns(&mut self, sql: &str) -> Result<Columns, Value> {
        self.round(async |client, prepared, answers| client.columns(prepared, sql, answers).await).await
    }

    /// A query's rows over the connection ([`Driven::query`]); the statement's error is an answer too.
    async fn query(&mut self, sql: &str, params: &[Value]) -> Result<Vec<Vec<Value>>, Value> {
        self.round(async |client, prepared, _| client.query(prepared, sql, params).await.map_err(ReplayError::Host)).await?.map_err(|e| refused(&e))
    }

    /// The schema's fingerprint over the connection ([`Driven::schema`]).
    async fn schema(&mut self) -> Result<crate::Schema, Value> {
        self.round(async |client, _, _| client.schema().await.map_err(ReplayError::Host)).await
    }

    /// The schema's fingerprint as it stands now ([`Driven::schema_now`]).
    async fn schema_now(&mut self) -> Result<crate::Schema, Value> {
        self.round(async |client, _, _| client.schema_now().await.map_err(ReplayError::Host)).await
    }

    /// A statement described over the connection ([`Driven::describe`]); the statement's error is an answer too.
    async fn describe(&mut self, sql: &str) -> Result<Value, Value> {
        self.round(async |client, _, _| client.describe(sql).await.map_err(ReplayError::Host)).await?.map_err(|e| refused(&e))
    }

    /// The tables each statement reads every row of where an index could narrow the read, in their
    /// order: each statement's plan ([`Driven::plan`]) a round of its own, in a transaction of its
    /// own, so that a lock one meets is that statement's alone, then the catalog of every relation
    /// the plans read, read once for them all ([`Driven::plan_catalog`]), then the checks of the
    /// foreign keys each statement's writes run ([`Connection::key_checks`]). Without the catalog no
    /// candidate is confirmed, so none is reported. With `reads`, each plan's reads too
    /// ([`crate::reads`]), which a partial index of the catalog's is part of.
    async fn scans(&mut self, statements: &[(&str, &Analysis)], reads: bool, scope: Scope) -> Vec<Result<Report, Value>> {
        let bounded = self.setup.is_some();
        let mut plans = Vec::with_capacity(statements.len());
        for (_, analysis) in statements {
            plans.push(self.round(async |client, _, _| client.plan(analysis, bounded, false).await.map(|(plan, _)| plan).map_err(ReplayError::Host)).await);
        }
        let mut relations = Vec::new();
        for plan in &plans {
            if let Ok(Plan::Read(plan)) = plan {
                for relation in crate::scans::postgres_relations(plan) {
                    if !relations.contains(&relation) {
                        relations.push(relation);
                    }
                }
            }
        }
        // With no relation to read, no round: one would open again a session a plan's lock retired.
        let mut catalog = if relations.is_empty() { Ok(Ok(Default::default())) } else { self.round(async |client, _, _| client.plan_catalog(&relations).await.map_err(ReplayError::Host)).await };
        let mut out = Vec::with_capacity(statements.len());
        for (plan, (sql, analysis)) in plans.into_iter().zip(statements) {
            out.push(match plan {
                Err(failure) => Err(failure),
                Ok(Plan::Unread(planned)) => Ok(planned.into()),
                Ok(Plan::Read(plan)) => match &mut catalog {
                    Ok(Ok(catalog)) => {
                        let placeholders = crate::scans::placeholders(sql, &analysis.rewritten);
                        let reads = reads.then(|| crate::reads::postgres(&plan, sql, &placeholders, &catalog.plan, analysis.capabilities.as_ref())).flatten();
                        let mut report = Report::from(Planned { scans: crate::scans::postgres(&plan, &placeholders, &catalog.plan), unchecked: None, reads });
                        match scope {
                            Scope::Statement => Ok(report),
                            Scope::WithKeys => self.key_checks(&mut report, analysis, &plan, catalog, &mut relations).await.map(|()| report),
                        }
                    }
                    Ok(Err(unread)) => Ok(Report { unchecked: Some(format!("with its indexes unread: {unread}")), ..Default::default() }),
                    Err(failure) => Err(failure.clone()),
                },
            });
        }
        out
    }

    /// Each read the plan of each statement makes ([`crate::reads`]), the plans asked for together
    /// ([`Driven::plans`]) and the catalog of every relation they read once; none for a statement
    /// whose plan the server didn't give, and whether a table another session holds locked is why.
    /// Each plan of such a table waits out its lock's bound, so the ones after are not asked for.
    async fn reads(&mut self, statements: &[(&str, &Analysis)]) -> Result<Reads, Value> {
        let bounded = self.setup.is_some();
        let texts: Vec<(&str, usize)> = statements.iter().map(|(_, analysis)| (analysis.rewritten.sql.as_str(), analysis.rewritten.order.len())).collect();
        let (mut plans, mut locked) = (Vec::with_capacity(texts.len()), false);
        for texts in texts.chunks(PLANS_TOGETHER) {
            let (some, met) = self.round(async |client, _, _| client.plans(texts, bounded).await.map_err(ReplayError::Host)).await?;
            plans.extend(some);
            locked = met;
            if locked {
                break;
            }
        }
        plans.resize(statements.len(), None);
        let mut relations = Vec::new();
        for relation in plans.iter().flatten().flat_map(crate::scans::postgres_relations) {
            if !relations.contains(&relation) {
                relations.push(relation);
            }
        }
        let catalog = if relations.is_empty() { Ok(Default::default()) } else { self.round(async |client, _, _| client.plan_catalog(&relations).await.map_err(ReplayError::Host)).await? };
        let Ok(catalog) = catalog else { return Ok((statements.iter().map(|_| None).collect(), locked)) };
        let reads = plans
            .iter()
            .zip(statements)
            .map(|(plan, (sql, analysis))| crate::reads::postgres(plan.as_ref()?, sql, &crate::scans::placeholders(sql, &analysis.rewritten), &catalog.plan, analysis.capabilities.as_ref()))
            .collect();
        Ok((reads, locked))
    }

    /// Adds to `planned` each table the foreign keys' checks that the statement analyzed as
    /// `analysis` runs read every row of, where an index on the key's columns could narrow the
    /// read: the checks of the keys that refer to a table its `plan` writes, which run outside the
    /// plan, for each row it deletes or whose key it changes ([`KEYS_QUERY`]). Each key's own query
    /// is planned as the statement was ([`Driven::explain`]), and a plan of it that reads its table
    /// whole is one no index serves ([`crate::scans::postgres_reads_whole`]), read with the catalog
    /// of the tables it reads, `catalog` holding those of `read` and taking the rest. A check the
    /// session can't plan as Postgres runs it, or that the server won't say anything of, leaves the
    /// statement unchecked, with its reason. A lock or a lost connection is the statement's, as on
    /// its own plan.
    async fn key_checks(&mut self, planned: &mut Report, analysis: &Analysis, plan: &Value, catalog: &mut ScanCatalog, read: &mut Vec<(String, String)>) -> Result<(), Value> {
        let (deletes, updates, set) = reylo_engine_postgres::capabilities::changes(&analysis.rewritten.sql);
        let writes = crate::scans::postgres_writes(plan, deletes, updates);
        // With no row deleted or changed of a table a foreign key refers to, as the catalog of the
        // plan's tables says, no round.
        if writes.iter().all(|w| {
            let key = (w.schema.clone(), w.name.clone());
            catalog.plan.leading.contains_key(&key) && !catalog.referenced.contains(&key)
        }) {
            return Ok(());
        }
        let keys = match self.round(async |client, _, _| client.keys(&writes, &set).await.map_err(ReplayError::Host)).await? {
            Ok(keys) => keys,
            Err(message) => {
                planned.unchecked.get_or_insert(format!("with an error: {message}"));
                return Ok(());
            }
        };
        let (keys, unplannable): (Vec<Key>, Vec<Key>) = keys.into_iter().partition(|key| key.plannable);
        if let Some(key) = unplannable.first() {
            planned.unchecked.get_or_insert(format!("for the foreign key from {} to {}: connect as a role that can read {} without row-level security, such as its owner", key.table, key.references, key.table));
        }
        if keys.is_empty() {
            return Ok(());
        }
        let bounded = self.setup.is_some();
        let queries: Vec<(&str, String, usize)> = keys.iter().map(|key| (key.query.as_str(), format!("({})", key.types.join(", ")), key.types.len())).collect();
        let plans: Vec<Result<Value, String>> = match self.round(async |client, _, _| client.explain(&queries, bounded, false).await.map(|(plans, _)| plans).map_err(ReplayError::Host)).await? {
            Ok(plans) => plans.into_iter().map(Ok).collect(),
            // The batch stops at the first key's query Postgres won't plan, as one that names a
            // table, a type or an operator the session may not use: each is planned alone, so
            // that the error is that key's, and the others are read.
            Err(_) if queries.len() > 1 => {
                let mut each = Vec::with_capacity(queries.len());
                for query in &queries {
                    let alone = self.round(async |client, _, _| client.explain(std::slice::from_ref(query), bounded, false).await.map(|(plans, _)| plans).map_err(ReplayError::Host)).await?;
                    each.push(alone.and_then(|plans| plans.into_iter().next().ok_or_else(|| "no plan".to_string())));
                }
                each
            }
            Err(message) => vec![Err(message)],
        };
        let mut missing = Vec::new();
        for relation in plans.iter().flatten().flat_map(crate::scans::postgres_relations) {
            if !read.contains(&relation) && !missing.contains(&relation) {
                missing.push(relation);
            }
        }
        if !missing.is_empty() {
            match self.round(async |client, _, _| client.plan_catalog(&missing).await.map_err(ReplayError::Host)).await? {
                Ok(more) => {
                    catalog.extend(more);
                    read.extend(missing);
                }
                Err(unread) => {
                    planned.unchecked.get_or_insert(format!("with its indexes unread: {unread}"));
                    return Ok(());
                }
            }
        }
        for (key, plan) in keys.into_iter().zip(&plans) {
            match plan {
                Ok(plan) => {
                    let scan = crate::scans::Scan { table: key.table, alias: None, join: false, condition: None, columns: key.columns };
                    let finding = Finding { scan, foreign_key: Some(key.references) };
                    if crate::scans::postgres_reads_whole(plan, &catalog.plan) && !planned.scans.contains(&finding) {
                        planned.scans.push(finding);
                    }
                }
                Err(message) => {
                    planned.unchecked.get_or_insert(format!("for the foreign key from {} to {}: {message}", key.table, key.references));
                }
            }
        }
        Ok(())
    }

    /// The tables the statement `sql` reads every row of where an index could narrow the read, and
    /// each read its plan makes ([`crate::reads`]): its plan ([`Driven::plan`]), then the catalog of
    /// each relation it reads that `known` doesn't hold yet ([`Driven::plan_catalog`]), read before
    /// anything else is sent, as when each statement is planned alone, and kept in `known` for the
    /// statements after it; then the checks of the foreign keys its writes run
    /// ([`Connection::key_checks`]).
    async fn scan(&mut self, sql: &str, analysis: &Analysis, known: &mut Known, scope: Scope) -> Result<Report, Value> {
        let bounded = self.setup.is_some();
        let (plan, witness) = self.round(async |client, _, _| client.plan(analysis, bounded, true).await.map_err(ReplayError::Host)).await?;
        let plan = match plan {
            Plan::Read(plan) => plan,
            Plan::Unread(planned) => return Ok(planned.into()),
        };
        // Something committed since the catalog was read, a schema change perhaps, or the session is
        // another's, or the server gives no witness: the plan reads all of its own.
        if witness.is_none() || witness != known.witness {
            *known = Known { witness, ..Known::default() };
        }
        let missing: Vec<_> = crate::scans::postgres_relations(&plan).into_iter().filter(|relation| !known.read.contains(relation)).collect();
        // With no relation to read, no round.
        if !missing.is_empty() {
            match self.round(async |client, _, _| client.plan_catalog(&missing).await.map_err(ReplayError::Host)).await? {
                Ok(catalog) => {
                    known.catalog.extend(catalog);
                    known.read.extend(missing);
                }
                Err(unread) => return Ok(Report { unchecked: Some(format!("with its indexes unread: {unread}")), ..Default::default() }),
            }
        }
        let placeholders = crate::scans::placeholders(sql, &analysis.rewritten);
        let catalog = &known.catalog.plan;
        let mut planned = Report::from(Planned { scans: crate::scans::postgres(&plan, &placeholders, catalog), unchecked: None, reads: crate::reads::postgres(&plan, sql, &placeholders, catalog, analysis.capabilities.as_ref()) });
        if scope == Scope::WithKeys {
            self.key_checks(&mut planned, analysis, &plan, &mut known.catalog, &mut known.read).await?;
        }
        Ok(planned)
    }

    /// Statements analyzed over the connection with their needs asked together
    /// ([`crate::replay::run_window`]), in their order, each slot as [`Connection::window`] says:
    /// a `None` slot is analyzed on its own ([`Connection::analyze`]).
    async fn analyze_window(&mut self, sql: &[&str]) -> Vec<Option<Result<Analysis, Value>>> {
        let mut slots = self.window(sql, async |client, prepared, cache| crate::replay::run_window::<crate::engines::postgres::Postgres, _>(sql, &answers::PreparedAnswers(client, prepared), cache).await).await;
        for (slot, text) in slots.iter_mut().zip(sql) {
            if let Some(Ok(analysis)) = slot {
                held_to_iso(&analysis.columns, &mut analysis.diagnostics, text, &self.client.date_style);
            }
        }
        slots
    }

    /// The columns of statements' results alone over the connection, their needs asked together
    /// ([`crate::replay::columns_window`]), in their order, each slot as [`Connection::window`]
    /// says: a `None` slot is asked on its own ([`Connection::columns`]).
    async fn columns_window(&mut self, sql: &[&str]) -> Vec<Option<Result<Columns, Value>>> {
        let mut slots = self.window(sql, async |client, prepared, cache| crate::replay::columns_window::<crate::engines::postgres::Postgres, _>(sql, &answers::PreparedAnswers(client, prepared), cache).await).await;
        for (slot, text) in slots.iter_mut().zip(sql) {
            if let Some(Ok(columns)) = slot {
                held_to_iso(&columns.columns, &mut columns.diagnostics, text, &self.client.date_style);
            }
        }
        slots
    }

    /// A window of statements `replay` reads over the connection, in their order. A slot is `None`
    /// where the window stopped before the statement finished, as at a session that ended under it:
    /// its caller asks it on its own, on a session opened again.
    async fn window<T>(&mut self, sql: &[&str], replay: impl AsyncFnOnce(&Driven, &Prepared, &mut AnswerCache<Describe>) -> Vec<Option<Result<T, ReplayError<HostError>>>>) -> Vec<Option<Result<T, Value>>> {
        let mut window: Vec<_> = sql.iter().map(|_| None).collect();
        // A session that cannot be opened again fails the first statement as it would alone, and
        // each after it tries again on its own.
        if let Err(failure) = self.ready().await {
            if let Some(first) = window.first_mut() {
                *first = Some(Err(failure));
            }
            return window;
        }
        let results = replay(&self.client, &self.prepared, &mut self.answers).await;
        let client = &self.client;
        for (slot, result) in window.iter_mut().zip(results) {
            *slot = match result {
                Some(Ok(answered)) => Some(Ok(answered)),
                // Retry only interrupted statements, never a settled cancellation or refusal.
                // The next request opens the replacement through Connection::ready.
                Some(Err(ReplayError::Host(e))) if e.kind == Kind::Ended || (client.is_closed() && e.code.is_none()) => {
                    client.retire();
                    None
                }
                Some(Err(error)) => {
                    if matches!(&error, ReplayError::Host(e) if e.kind == Kind::Locked) {
                        client.retire();
                    }
                    Some(Err(crate::failed(&error, false)))
                }
                None => None,
            };
        }
        window
    }

    /// The analyses of statements the host sent together, in their order, each with a note for each
    /// table its plan reads whole, for the type check's hover, where its flag asks for the plan
    /// ([`crate::plans`]). A plan that fails, or stops at a lock, says nothing, and fails nothing.
    async fn run(&mut self, statements: &[(&str, bool)]) -> Vec<Result<Analysis, Value>> {
        let mut analyses = Vec::with_capacity(statements.len());
        match statements {
            // A statement sent alone is analyzed as it always was.
            [(one, _)] => analyses.push(self.analyze(one).await),
            _ => {
                let sql: Vec<&str> = statements.iter().map(|(sql, _)| *sql).collect();
                for (slot, text) in self.analyze_window(&sql).await.into_iter().zip(sql) {
                    analyses.push(match slot {
                        Some(analyzed) => analyzed,
                        None => self.analyze(text).await,
                    });
                }
            }
        }
        let planned: Vec<usize> = (0..statements.len()).filter(|&at| statements[at].1 && analyses[at].as_ref().is_ok_and(|a| a.diagnostics.is_empty())).collect();
        let scans = self.scans(&planned.iter().filter_map(|&at| Some((statements[at].0, analyses[at].as_ref().ok()?))).collect::<Vec<_>>(), false, Scope::WithKeys).await;
        for (at, planned) in planned.into_iter().zip(scans) {
            if let (Ok(analysis), Ok(planned)) = (&mut analyses[at], planned) {
                planned.note(analysis, "Postgres");
            }
        }
        analyses
    }
}

/// The statement a `run` asks for, and whether it asks for its plan's notes ([`crate::plans`]).
fn statement(request: &Value) -> (&str, bool) {
    (request["sql"].as_str().unwrap_or_default(), crate::plans(request))
}

/// The program's answer to a `run`: its analysis, or why there is none.
fn answered(analyzed: Result<Analysis, Value>) -> Value {
    match analyzed {
        Ok(analysis) => json!({ "status": "analysis", "analysis": analysis }),
        Err(failure) => failure,
    }
}

/// The program's answer for what the server refused a statement with, at the character its message
/// points at where it gives one.
fn refused(e: &crate::DbError) -> Value {
    let mut answer = json!({ "status": "error", "message": e.message, "code": e.code });
    if let Some(position) = e.position {
        answer["position"] = json!(position);
    }
    answer
}

/// Why an analysis can't run through the transaction pooler a URL names: Supabase's pooler on port
/// 6543, whose transaction mode shares server sessions between clients and keeps one client's
/// prepared statements on them for the next, so the statements an analysis prepares collide by
/// name with those another type check, or one that was stopped, left there ("prepared statement
/// \"s5\" already exists"), and its describes fail. Its session pooler and the direct connection
/// give each client a session of its own.
pub fn transaction_pooler(url: &str) -> Option<String> {
    let Parsed { config, .. } = parse(url, &|key| std::env::var(key).ok()).ok()?;
    let ports = config.get_ports();
    config.get_hosts().iter().enumerate().find_map(|(i, host)| {
        let tokio_postgres::config::Host::Tcp(name) = host else { return None };
        let port = ports.get(i).or(ports.first()).copied().unwrap_or(5432);
        // A name may end in the root's dot, as the same host's absolute form.
        let lower = name.to_ascii_lowercase();
        (port == 6543 && lower.strip_suffix('.').unwrap_or(&lower).ends_with(".pooler.supabase.com")).then(|| {
            format!("{name}:6543 is Supabase's transaction pooler, which shares server sessions between clients, and the statements the type check prepares on one collide with other clients' there: point direct_url in .reylo.yaml at its session pooler, port 5432 on the same host, or at the direct connection")
        })
    })
}

/// Where a libpq URL connects, as this engine reads it with the system's user that `env` gives: its hosts,
/// host addresses, ports, user, database and options. A test holds the names of a cache's entries
/// to it (rust/reylo-build/src/analysis.rs), so that two URLs named alike reach one database.
#[doc(hidden)]
pub fn target(url: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let Parsed { config, .. } = parse(url, env)?;
    Ok(format!("{:?} {:?} {:?} {:?} {:?} {:?}", config.get_hosts(), config.get_hostaddrs(), config.get_ports(), config.get_user(), config.get_dbname(), config.get_options()))
}

/// A connection to the database a libpq URL names, as the program opens one, and the server's
/// version as it reports it when the connection starts (`server_version`), which costs no round
/// trip: its number alone, `18.1` of `18.1 (Homebrew)`.
pub async fn open(url: &str) -> Result<(Client, String), Failure> {
    let Started { client, version, .. } = connect(url, None).await.map_err(|answer| Failure::of(&answer))?;
    Ok((client, server_version(&version)))
}

/// As [`open`], for a caller that may give up on a session with requests still on it ([`Driven::retire`]).
pub async fn open_driven(url: &str) -> Result<(Driven, String), Failure> {
    let started = connect(url, None).await.map_err(|answer| Failure::of(&answer))?;
    let version = server_version(&started.version);
    Ok((Driven::new(started, url), version))
}

/// The error a server refuses a connection with when the role, the database or the server is at its
/// limit of connections.
const TOO_MANY_CONNECTIONS: &str = "53300";

/// How many times, and how far apart, a connection that stands in for a retired one is asked again.
const REPLACEMENT_TRIES: u32 = 20;
const REPLACEMENT_WAIT: Duration = Duration::from_millis(50);

/// As [`open_driven`], to stand in for a session just retired ([`Driven::retire`]). That session
/// leaves the server a moment after it is closed, and until it has, a server at a limit of
/// connections counts it: that refusal is asked again, for up to a second.
pub async fn open_replacement(url: &str) -> Result<(Driven, String), Failure> {
    let mut tries = 0;
    loop {
        match connect(url, None).await {
            Ok(started) => {
                let version = server_version(&started.version);
                return Ok((Driven::new(started, url), version));
            }
            Err(answer) if answer["code"] == TOO_MANY_CONNECTIONS && tries < REPLACEMENT_TRIES => {
                tries += 1;
                tokio::time::sleep(REPLACEMENT_WAIT).await;
            }
            Err(answer) => return Err(Failure::of(&answer)),
        }
    }
}

/// The diagnostic code of a statement whose dates the session writes in another style than ISO's.
pub const DATE_STYLE: u32 = 24;

/// A session whose `DateStyle` is not ISO's writes a `date`, a `timestamp` and a `timestamptz` in
/// a form no reader can take back (`04/03/2026` is two days), which the run time refuses: where
/// the type check's own session has such a style, from its role, its database or the server, the
/// application's is likely to as well, so a statement that returns one of those types is an error
/// here, before it runs. JSON is written in ISO's style whatever the setting. Nothing is added to
/// a statement that has an error already. `reylo/.cache/` keeps an analysis by its schema's
/// fingerprint, which the session's DateStyle is part of
/// ([`crate::engines::postgres::schema_fingerprint`]), so the error goes when the style does. A Rust build keeps the same entry and reads past the error, since sqlx reads
/// every value in the binary format, which no DateStyle changes (rust/reylo-build/src/analysis.rs).
fn held_to_iso(columns: &[Column], diagnostics: &mut Vec<Diagnostic>, sql: &str, date_style: &str) {
    let style = date_style.split(',').next().unwrap_or_default().trim();
    if style.is_empty() || style.eq_ignore_ascii_case("iso") || !diagnostics.is_empty() {
        return;
    }
    let Some(column) = columns.iter().find(|c| writes_dates(&c.ty)) else { return };
    let message = format!(
        "Column \"{}\" holds a date or a time, which this database writes in the {style} style (its DateStyle is {date_style}, set on the role, the database or the server) and .run() reads in the ISO style alone: set it to ISO, as in alter database … set datestyle = 'ISO', or on every connection, the application's too, as options=-c%20datestyle%3DISO in a URL. A connection keeps the style it started with, so an editor's type check sees the change once its TypeScript server restarts.",
        column.name
    );
    diagnostics.push(Diagnostic { message, start: 0, length: sql.trim_end().len().max(1), code: DATE_STYLE, server_code: None });
}

/// Whether a value of the type holds a date, a timestamp or a timestamptz as the server's text: in
/// itself, or in an array, a range or a row value, and inside JSON in a range alone, whose text is the
/// session's there too, where a date's is ISO's always.
fn writes_dates(ty: &reylo_engine_core::types::Type) -> bool {
    use reylo_engine_core::types::Kind;
    match &ty.kind {
        Kind::Date(_) | Kind::DateTime(_) | Kind::Instant(_) => true,
        Kind::JsonEncoded(document) => writes_ranges_of_dates(&document.value.ty),
        _ => ty.inner().into_iter().any(writes_dates),
    }
}

/// Whether a value inside JSON the statement builds holds a range of dates, which is its text there.
fn writes_ranges_of_dates(ty: &reylo_engine_core::types::Type) -> bool {
    use reylo_engine_core::types::Kind;
    match &ty.kind {
        Kind::Range(_) | Kind::Multirange(_) => writes_dates(ty),
        _ => ty.inner().into_iter().any(writes_ranges_of_dates),
    }
}

/// What names this program's analyses in `reylo/.cache/` beside the statement and the schema
/// ([`Program::fingerprint`]), whichever host writes them: this program for the type check, or a Rust
/// build (reylo-build).
pub fn cache_fingerprint() -> String {
    crate::cache_fingerprint(crate::engines::postgres::FINGERPRINT, &[])
}

/// The schema's fingerprint, read over `client` as every host reads it, so that each reads the
/// entries the others write ([`crate::Schema`]): the answer of the engine's query
/// ([`crate::engines::postgres::schema_fingerprint`]), one MD5.
pub async fn schema(client: &Client) -> Result<crate::Schema, tokio_postgres::Error> {
    // With no parameter to type, one round trip: the query is parsed and run together, unnamed.
    let rows = client.query_typed(crate::engines::postgres::schema_fingerprint::QUERY.as_str(), &[]).await?;
    Ok(crate::Schema::of(&rows.iter().map(|row| vec![row.get::<_, Option<String>>(0).map_or(Value::Null, Value::from)]).collect::<Vec<_>>(), None))
}

/// The number of a `server_version`: `18.1` of `18.1 (Homebrew)`.
fn server_version(reported: &str) -> String {
    reported.split_whitespace().next().unwrap_or_default().to_string()
}

/// A foreign key whose check a statement runs ([`KEYS_QUERY`]): the table it references and its
/// own, each by name, its columns, the query its trigger looks the rows that refer to a row up
/// with, whose parameters take the types `types`, and whether the session plans that query as
/// Postgres runs it.
struct Key {
    references: String,
    table: String,
    columns: Vec<String>,
    types: Vec<String>,
    query: String,
    plannable: bool,
}

/// Whether the write `w` may change a column of the key `$k` refers to: an update that sets one, or
/// a column a stored generated one of them is computed from, or any update where the statement sets
/// columns no name says (`cols` null) ([`KEYS_QUERY`]). `$k` is the key's row, with its `confrelid`
/// and `confkey`. Postgres records a generated column's inputs on the column itself before 15, and
/// on its expression from 15 on.
macro_rules! key_changed {
    ($k:literal) => {
        concat!(
            "(w.updates AND (w.cols IS NULL OR ", $k, ".confkey OPERATOR(pg_catalog.&&) w.cols OR EXISTS (SELECT 1 FROM pg_catalog.pg_attribute g JOIN pg_catalog.pg_depend d \
              ON d.refclassid OPERATOR(pg_catalog.=) 'pg_catalog.pg_class'::pg_catalog.regclass AND d.refobjid OPERATOR(pg_catalog.=) g.attrelid \
              AND d.refobjsubid::pg_catalog.int2 OPERATOR(pg_catalog.=) ANY (w.cols) \
              AND (d.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_class'::pg_catalog.regclass AND d.objid OPERATOR(pg_catalog.=) g.attrelid AND d.objsubid::pg_catalog.int2 OPERATOR(pg_catalog.=) g.attnum \
                OR d.classid OPERATOR(pg_catalog.=) 'pg_catalog.pg_attrdef'::pg_catalog.regclass AND d.objid OPERATOR(pg_catalog.=) ANY (ARRAY(SELECT ad.oid FROM pg_catalog.pg_attrdef ad \
                  WHERE ad.adrelid OPERATOR(pg_catalog.=) g.attrelid AND ad.adnum OPERATOR(pg_catalog.=) g.attnum))) \
              WHERE g.attrelid OPERATOR(pg_catalog.=) ", $k, ".confrelid AND g.attnum OPERATOR(pg_catalog.=) ANY (", $k, ".confkey) AND g.attgenerated OPERATOR(pg_catalog.=) 's'::pg_catalog.\"char\")))"
        )
    };
}

/// Whether the key `$k` has a trigger on the table it refers to for the event `$event` (`8` a delete,
/// `16` an update, of `pg_trigger.tgtype`) that fires in a session whose replication role is the
/// default: one enabled for it (`O`) or always (`A`) ([`KEYS_QUERY`]).
macro_rules! key_fires {
    ($k:literal, $event:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM pg_catalog.pg_trigger t WHERE t.tgconstraint OPERATOR(pg_catalog.=) ", $k, ".oid AND t.tgrelid OPERATOR(pg_catalog.=) ", $k, ".confrelid \
              AND (t.tgtype OPERATOR(pg_catalog.&) '", $event, "'::pg_catalog.int2) OPERATOR(pg_catalog.<>) '0'::pg_catalog.int2 \
              AND t.tgenabled OPERATOR(pg_catalog.=) ANY ('{O,A}'::pg_catalog.\"char\"[]))"
        )
    };
}

/// The foreign keys whose checks a statement's writes run, `$1` to `$5` naming each table it writes
/// by schema and name, and saying whether it may delete its rows, whether it may change them and
/// whether its updates may set any column, and `$6` the columns its updates set (`*` for any). A
/// key is checked where a row of the table it references is deleted, or has a column of the key
/// changed: one the update sets, or one stored and generated from a column it sets. Postgres checks
/// it in the triggers it gives the referenced table for the key, one for its deletes and one for its
/// updates, so a key whose trigger for the write is missing, as a `NOT ENFORCED` key's, or doesn't
/// fire in an ordinary session, is never checked by it ([`key_fires`]). A partitioned table's key is
/// copied onto each partition, and each copy has triggers of its own: a copy is checked as the key
/// it was copied from, read once, and `declared` holds each key and copy with what the key declares. A key's action writes its own table in turn, whose keys are
/// checked as well: a cascade deletes its rows, and `SET NULL`, `SET DEFAULT` and an update's cascade
/// change its key, a delete's `SET NULL (…)` and `SET DEFAULT (…)` only the columns they name, which
/// Postgres keeps from 15 on (`confdelsetcols`, read from the row as JSON, which before 15 has none).
///
/// Each key comes with the query `RI_FKey_noaction_del` in `ri_triggers.c` runs for a row, written
/// as it writes it: the key's table read `ONLY` unless partitioned, and for each column the key's
/// own equality operator between a parameter of the referenced column's type and the column, each
/// side cast to the operator's type where it differs. A cascade's delete and a `SET NULL`'s update
/// read the table by the same condition. Postgres runs it as the table's owner, with no row-level
/// security, so the session plans it as Postgres runs it only where no row-level security applies
/// to it there, which the key says (`plannable`); a privilege the session lacks is an error of the
/// query's own.
const KEYS_QUERY: &str = concat!(
    "WITH RECURSIVE \
    top(oid, deletes, updates, wide) AS (SELECT c.oid, t.d, t.u, t.a \
      FROM ROWS FROM (pg_catalog.unnest($1::pg_catalog.text[]), pg_catalog.unnest($2::pg_catalog.text[]), pg_catalog.unnest($3::pg_catalog.bool[]), pg_catalog.unnest($4::pg_catalog.bool[]), \
        pg_catalog.unnest($5::pg_catalog.bool[])) AS t(s, n, d, u, a) \
      JOIN pg_catalog.pg_namespace ns ON ns.nspname OPERATOR(pg_catalog.=) t.s \
      JOIN pg_catalog.pg_class c ON c.relnamespace OPERATOR(pg_catalog.=) ns.oid AND c.relname OPERATOR(pg_catalog.=) t.n), \
    declared(oid, root, confrelid, confkey, conrelid, conkey, confdeltype, confupdtype) AS ( \
        SELECT k.oid, k.oid, k.confrelid, k.confkey, k.conrelid, k.conkey, k.confdeltype, k.confupdtype FROM pg_catalog.pg_constraint k \
        WHERE k.contype OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\" AND k.conparentid OPERATOR(pg_catalog.=) '0'::pg_catalog.oid \
      UNION ALL SELECT k.oid, d.root, k.confrelid, k.confkey, d.conrelid, d.conkey, d.confdeltype, d.confupdtype \
        FROM pg_catalog.pg_constraint k JOIN declared d ON k.conparentid OPERATOR(pg_catalog.=) d.oid WHERE k.conparentid OPERATOR(pg_catalog.>) '0'::pg_catalog.oid), \
    write(oid, deletes, updates, cols) AS ( \
      SELECT top.oid, top.deletes, top.updates, CASE WHEN top.wide OR '*'::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($6::pg_catalog.text[]) THEN NULL \
        ELSE ARRAY(SELECT a.attnum FROM pg_catalog.pg_attribute a WHERE a.attrelid OPERATOR(pg_catalog.=) top.oid AND a.attname::pg_catalog.text OPERATOR(pg_catalog.=) ANY ($6::pg_catalog.text[])) END FROM top \
      UNION SELECT k.conrelid, v.deletes, v.updates, v.cols FROM write w JOIN declared k ON k.confrelid OPERATOR(pg_catalog.=) w.oid \
        CROSS JOIN LATERAL (VALUES \
          (w.deletes AND k.confdeltype OPERATOR(pg_catalog.=) 'c'::pg_catalog.\"char\" AND ", key_fires!("k", "8"), ", true, false, '{}'::pg_catalog.int2[]), \
          (w.deletes AND k.confdeltype OPERATOR(pg_catalog.=) ANY ('{n,d}'::pg_catalog.\"char\"[]) AND ", key_fires!("k", "8"), ", false, true, \
            (SELECT CASE WHEN pg_catalog.jsonb_typeof(pg_catalog.to_jsonb(r) OPERATOR(pg_catalog.->) 'confdelsetcols'::pg_catalog.text) OPERATOR(pg_catalog.=) 'array'::pg_catalog.text \
              AND pg_catalog.jsonb_array_length(pg_catalog.to_jsonb(r) OPERATOR(pg_catalog.->) 'confdelsetcols'::pg_catalog.text) OPERATOR(pg_catalog.>) 0 \
            THEN ARRAY(SELECT x::pg_catalog.int2 FROM pg_catalog.jsonb_array_elements_text(pg_catalog.to_jsonb(r) OPERATOR(pg_catalog.->) 'confdelsetcols'::pg_catalog.text) AS x) \
            ELSE r.conkey END FROM pg_catalog.pg_constraint r WHERE r.oid OPERATOR(pg_catalog.=) k.root)), \
          (", key_changed!("k"), " AND k.confupdtype OPERATOR(pg_catalog.=) ANY ('{c,n,d}'::pg_catalog.\"char\"[]) AND ", key_fires!("k", "16"), ", false, true, k.conkey)) AS v(acts, deletes, updates, cols) \
        WHERE v.acts) \
    SELECT r.relname::pg_catalog.text, c.relname::pg_catalog.text, \
      ARRAY(SELECT a.attname::pg_catalog.text FROM pg_catalog.unnest(k.conkey) WITH ORDINALITY AS u(n, i) \
        JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) k.conrelid AND a.attnum OPERATOR(pg_catalog.=) u.n ORDER BY u.i), \
      ARRAY(SELECT pg_catalog.format_type(a.atttypid, NULL) FROM pg_catalog.unnest(k.confkey) WITH ORDINALITY AS u(n, i) \
        JOIN pg_catalog.pg_attribute a ON a.attrelid OPERATOR(pg_catalog.=) k.confrelid AND a.attnum OPERATOR(pg_catalog.=) u.n ORDER BY u.i), \
      'select 1 from ' OPERATOR(pg_catalog.||) CASE WHEN c.relkind OPERATOR(pg_catalog.=) 'p'::pg_catalog.\"char\" THEN '' ELSE 'only ' END \
        OPERATOR(pg_catalog.||) pg_catalog.quote_ident(cn.nspname) OPERATOR(pg_catalog.||) '.' OPERATOR(pg_catalog.||) pg_catalog.quote_ident(c.relname) OPERATOR(pg_catalog.||) ' x where ' \
        OPERATOR(pg_catalog.||) (SELECT pg_catalog.string_agg(pg_catalog.format('$%s%s OPERATOR(%I.%s) x.%I%s', u.i, \
            CASE WHEN pa.atttypid OPERATOR(pg_catalog.=) o.oprleft THEN '' ELSE '::' OPERATOR(pg_catalog.||) pg_catalog.format_type(o.oprleft, NULL) END, \
            onsp.nspname, o.oprname, fa.attname, \
            CASE WHEN fa.atttypid OPERATOR(pg_catalog.=) o.oprright THEN '' ELSE '::' OPERATOR(pg_catalog.||) pg_catalog.format_type(o.oprright, NULL) END), ' and ' ORDER BY u.i) \
          FROM ROWS FROM (pg_catalog.unnest(k.conkey), pg_catalog.unnest(k.confkey), pg_catalog.unnest(k.conpfeqop)) WITH ORDINALITY AS u(f, p, op, i) \
          JOIN pg_catalog.pg_attribute fa ON fa.attrelid OPERATOR(pg_catalog.=) k.conrelid AND fa.attnum OPERATOR(pg_catalog.=) u.f \
          JOIN pg_catalog.pg_attribute pa ON pa.attrelid OPERATOR(pg_catalog.=) k.confrelid AND pa.attnum OPERATOR(pg_catalog.=) u.p \
          JOIN pg_catalog.pg_operator o ON o.oid OPERATOR(pg_catalog.=) u.op \
          JOIN pg_catalog.pg_namespace onsp ON onsp.oid OPERATOR(pg_catalog.=) o.oprnamespace), \
      NOT pg_catalog.row_security_active(k.conrelid) \
    FROM pg_catalog.pg_constraint k \
    JOIN pg_catalog.pg_class c ON c.oid OPERATOR(pg_catalog.=) k.conrelid JOIN pg_catalog.pg_namespace cn ON cn.oid OPERATOR(pg_catalog.=) c.relnamespace \
    JOIN pg_catalog.pg_class r ON r.oid OPERATOR(pg_catalog.=) k.confrelid \
    WHERE k.oid OPERATOR(pg_catalog.=) ANY (ARRAY(SELECT f.root FROM write w JOIN declared f ON f.confrelid OPERATOR(pg_catalog.=) w.oid \
      WHERE w.deletes AND ", key_fires!("f", "8"), " OR ", key_changed!("f"), " AND ", key_fires!("f", "16"), ")) \
    ORDER BY r.relname, c.relname, k.conname"
);

#[derive(Default)]
struct ScanCatalog {
    plan: PgCatalog,
    referenced: std::collections::HashSet<(String, String)>,
}

impl ScanCatalog {
    fn extend(&mut self, other: Self) {
        self.plan.extend(other.plan);
        self.referenced.extend(other.referenced);
    }
}

/// The catalog's word on the relations a plan reads ([`crate::scans::PgCatalog`]): each one's
/// partitioned table, the first column of each index on it, and whether a foreign key refers to it,
/// by schema and name. No index of `pg_constraint` leads with `confrelid`, so the tables a key refers
/// to are read in one scan of it.
async fn scan_catalog(client: &Client, relations: &[(String, String)]) -> Result<ScanCatalog, tokio_postgres::Error> {
    let mut catalog = ScanCatalog::default();
    if relations.is_empty() {
        return Ok(catalog);
    }
    let (schemas, names): (Vec<String>, Vec<String>) = relations.iter().cloned().unzip();
    // Its parameters typed here, so it is parsed and run in one round trip, unnamed.
    let text_array = tokio_postgres::types::Type::TEXT_ARRAY;
    let rows = client
        .query_typed(
            "select n.nspname::pg_catalog.text, c.relname::pg_catalog.text, rn.nspname::pg_catalog.text, r.relname::pg_catalog.text, i.relname::pg_catalog.text, a.attname::pg_catalog.text, \
             coalesce(am.amname OPERATOR(pg_catalog.=) 'btree' and x.indisvalid and x.indpred is null, false), \
             coalesce(a.atttypid OPERATOR(pg_catalog.=) ANY ('{text,varchar,bpchar,name}'::pg_catalog.regtype[]::pg_catalog.oid[]), false), \
             pg_catalog.pg_get_expr(x.indpred, x.indrelid), \
             f.confrelid is not null \
             from pg_catalog.pg_class c \
             join pg_catalog.pg_namespace n on n.oid OPERATOR(pg_catalog.=) c.relnamespace \
             left join pg_catalog.pg_class r on r.oid OPERATOR(pg_catalog.=) pg_catalog.pg_partition_root(c.oid)::pg_catalog.oid \
             left join pg_catalog.pg_namespace rn on rn.oid OPERATOR(pg_catalog.=) r.relnamespace \
             left join pg_catalog.pg_index x on x.indrelid OPERATOR(pg_catalog.=) c.oid \
             left join pg_catalog.pg_class i on i.oid OPERATOR(pg_catalog.=) x.indexrelid \
             left join pg_catalog.pg_am am on am.oid OPERATOR(pg_catalog.=) i.relam \
             left join pg_catalog.pg_attribute a on a.attrelid OPERATOR(pg_catalog.=) c.oid and a.attnum OPERATOR(pg_catalog.=) x.indkey[0] \
             left join (select distinct k.confrelid from pg_catalog.pg_constraint k where k.contype OPERATOR(pg_catalog.=) 'f'::pg_catalog.\"char\") f on f.confrelid OPERATOR(pg_catalog.=) c.oid \
             where (n.nspname::pg_catalog.text, c.relname::pg_catalog.text) in (select * from rows from (pg_catalog.unnest($1::pg_catalog.text[]), pg_catalog.unnest($2::pg_catalog.text[])))",
            &[(&schemas, text_array.clone()), (&names, text_array)],
        )
        .await?;
    for row in rows {
        let key = (row.get::<_, String>(0), row.get::<_, String>(1));
        if row.get::<_, bool>(9) {
            catalog.referenced.insert(key.clone());
        }
        let catalog = &mut catalog.plan;
        if let (Some(schema), Some(root)) = (row.get::<_, Option<String>>(2), row.get::<_, Option<String>>(3)) {
            catalog.roots.insert(key.clone(), (schema, root));
        }
        if let (Some(index), Some(predicate)) = (row.get::<_, Option<String>>(4), row.get::<_, Option<String>>(8)) {
            catalog.predicates.insert((key.0.clone(), index), predicate);
        }
        let leading = catalog.leading.entry(key.clone()).or_default();
        if let (Some(index), Some(column)) = (row.get::<_, Option<String>>(4), row.get::<_, Option<String>>(5)) {
            if row.get::<_, bool>(6) && !leading.contains(&column) {
                leading.push(column.clone());
            }
            if row.get::<_, bool>(7) {
                catalog.textual.insert((key.0.clone(), key.1.clone(), column.clone()));
            }
            catalog.index_leading.insert((key.0.clone(), index), column);
        }
    }
    Ok(catalog)
}

/// The statements of one command line's run, analyzed over one connection, which keeps the engine's
/// answers between them.
pub struct Session {
    connection: Connection,
    /// The server's version ([`open`]).
    pub version: String,
}

impl Session {
    pub async fn open(url: &str) -> Result<Session, Failure> {
        if let Some(refusal) = transaction_pooler(url) {
            return Err(Failure::Error(refusal));
        }
        let started = connect(url, None).await.map_err(|answer| Failure::of(&answer))?;
        let (setup, version) = (lock_wait(&started.client).await, server_version(&started.version));
        Ok(Session { connection: Connection::new(Driven::new(started, url), url, None, setup), version })
    }

    /// Drops the answers kept from earlier statements, for a caller that outlives a schema change.
    pub fn forget(&mut self) {
        self.connection.answers.clear();
    }

    /// Sets the session up for text an editor sends on its own: read-only, since parsing a statement can run a type's input function, and giving up on a table's lock after `seconds`. A connection that replaces this one is set up the same way.
    pub async fn for_an_editor(&mut self, seconds: u32) -> Result<(), String> {
        let setup = format!("set lock_timeout = '{seconds}s'; set default_transaction_read_only = on");
        self.connection.client.batch_execute(&setup).await.map_err(|e| e.to_string())?;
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

    /// Internal to the CLI. No plan runs until every request here has settled or the connection
    /// has been retired. The ordinary single-statement path takes any unfinished slot in order.
    #[doc(hidden)]
    pub async fn analyze_window(&mut self, sql: &[&str]) -> Vec<Option<Result<Analysis, Failure>>> {
        self.connection.analyze_window(sql).await.into_iter().map(|slot| slot.map(|analyzed| analyzed.map_err(|answer| Failure::of(&answer)))).collect()
    }

    /// [`Session::analyze_window`] for the columns of each statement's result alone
    /// ([`Session::columns`]), for the schema reader, which takes any unfinished slot in order on its own.
    pub(crate) async fn columns_window(&mut self, sql: &[&str]) -> Vec<Option<Result<Columns, Failure>>> {
        self.connection.columns_window(sql).await.into_iter().map(|slot| slot.map(|columns| columns.map_err(|answer| Failure::of(&answer)))).collect()
    }

    /// Runs a catalog query on this session and returns its rows as JSON values.
    pub async fn query(&mut self, sql: &str) -> Result<Vec<Vec<Value>>, Failure> {
        self.connection.query(sql, &[]).await.map_err(|answer| Failure::of(&answer))
    }

    /// The tables the statement `sql` reads every row of where an index could narrow the read, and
    /// each read its plan makes ([`Connection::scans`]).
    pub async fn scans(&mut self, sql: &str, analysis: &Analysis) -> Result<crate::scans::Planned, Failure> {
        self.report(sql, analysis, None, Scope::Statement).await.map(Report::into_plan)
    }

    /// [`Session::scans`], the catalog `known` holds read only where the plan reads a relation it
    /// lacks, and what is read kept in it ([`Connection::scan`]). Internal to the CLI.
    #[doc(hidden)]
    pub async fn scans_known(&mut self, sql: &str, analysis: &Analysis, known: &mut Known) -> Result<crate::scans::Planned, Failure> {
        self.report(sql, analysis, Some(known), Scope::Statement).await.map(Report::into_plan)
    }

    /// Each read the plan of each statement makes ([`Connection::reads`]). Internal to the CLI.
    #[doc(hidden)]
    pub async fn reads(&mut self, statements: &[(&str, &Analysis)]) -> Result<Reads, Failure> {
        self.connection.reads(statements).await.map_err(|answer| Failure::of(&answer))
    }

    /// The CLI also plans the checks made by the statement's foreign key triggers.
    #[doc(hidden)]
    pub async fn scan_report(&mut self, sql: &str, analysis: &Analysis, known: Option<&mut Known>) -> Result<Report, Failure> {
        self.report(sql, analysis, known, Scope::WithKeys).await
    }

    async fn report(&mut self, sql: &str, analysis: &Analysis, known: Option<&mut Known>, scope: Scope) -> Result<Report, Failure> {
        match known {
            Some(known) => self.connection.scan(sql, analysis, known, scope).await,
            None => self.connection.scans(&[(sql, analysis)], true, scope).await.pop().expect("a plan for the statement"),
        }.map_err(|answer| Failure::of(&answer))
    }

    /// The schema's fingerprint ([`Connection::schema`]).
    pub async fn schema(&mut self) -> Result<crate::Schema, Failure> {
        self.connection.schema().await.map_err(|answer| Failure::of(&answer))
    }

    /// The schema's fingerprint as it stands now ([`Driven::schema_now`]). Internal to the CLI.
    #[doc(hidden)]
    pub async fn schema_now(&mut self) -> Result<crate::Schema, Failure> {
        self.connection.schema_now().await.map_err(|answer| Failure::of(&answer))
    }

    /// What shows that nothing the session reads of the schema has changed ([`Driven::witness`]).
    /// Internal to the CLI.
    #[doc(hidden)]
    pub async fn witness(&mut self) -> Option<String> {
        // A connection the server has closed gives none: the round asks again over another.
        self.connection.round(async |client, _, _| match client.witness().await {
            None if client.is_closed() => Err(ReplayError::Host(HostError::new(Kind::Ended, "the connection is closed"))),
            witness => Ok(witness),
        }).await.ok().flatten()
    }
}

impl Program for Postgres {
    fn call(&self, request: &str) -> String {
        reylo_engine_core::api::call::<crate::engines::postgres::Postgres>(request)
    }

    fn fingerprint(&self) -> String {
        cache_fingerprint()
    }

    async fn serve_runs(&mut self, requests: &[Value]) -> Option<Vec<Value>> {
        let conn = requests.first()?["conn"].as_u64().unwrap_or(0);
        let Some(c) = self.connections.get_mut(&conn) else { return Some(requests.iter().map(|_| closed(conn)).collect()) };
        let statements: Vec<(&str, bool)> = requests.iter().map(statement).collect();
        Some(c.run(&statements).await.into_iter().map(answered).collect())
    }

    async fn serve(&mut self, request: &Value) -> Option<Value> {
        let op = crate::Op::of(request)?;
        let conn = request["conn"].as_u64().unwrap_or(0);
        let sql = request["sql"].as_str().unwrap_or_default();
        if !matches!(op, crate::Op::Open | crate::Op::Close) && !self.connections.contains_key(&conn) {
            return Some(closed(conn));
        }
        Some(match op {
            crate::Op::Open => {
                let url = request["url"].as_str().unwrap_or_default();
                let bridge = request["bridge"].as_str().map(String::from);
                if let Some(refusal) = transaction_pooler(url) {
                    return Some(json!({ "status": "error", "message": refusal }));
                }
                match connect(url, bridge.as_deref()).await {
                    Ok(started) => {
                        let (setup, version) = (lock_wait(&started.client).await, server_version(&started.version));
                        self.next += 1;
                        self.connections.insert(self.next, Connection { answers: crate::lasting(), ..Connection::new(Driven::new(started, url), url, bridge, setup) });
                        json!({ "status": "opened", "conn": self.next, "version": version })
                    }
                    Err(failure) => failure,
                }
            }
            crate::Op::Run => answered(self.connections.get_mut(&conn).expect("open, checked above").run(&[statement(request)]).await.pop().expect("an analysis of the statement")),
            // A statement described on the connection, as the engine's own describe reads it: for a
            // host that runs the engine's analysis over this connection itself (EngineCore's `analyze`).
            crate::Op::Describe => match self.connections.get_mut(&conn).expect("open, checked above").describe(sql).await {
                Ok(mut described) => {
                    described["status"] = json!("described");
                    described
                }
                Err(failure) => failure,
            },
            // A query on the connection, its parameters bound and its values read as the engine's
            // catalog queries are (a host's own catalog queries).
            crate::Op::Query => match self.connections.get_mut(&conn).expect("open, checked above").query(sql, &request["params"].as_array().cloned().unwrap_or_default()).await {
                Ok(rows) => json!({ "status": "rows", "rows": rows }),
                Err(failure) => failure,
            },
            // The schema's fingerprint, as every host reads it ([`schema`]).
            crate::Op::Schema => match self.connections.get_mut(&conn).expect("open, checked above").schema_now().await {
                Ok(schema) => schema.answer(),
                Err(failure) => failure,
            },
            // The schema changed: what the engine was told about the old one is stale.
            crate::Op::Forget => {
                let c = self.connections.get_mut(&conn).expect("open, checked above");
                c.answers.clear();
                c.prepared = Prepared::default();
                json!({ "status": "ok" })
            }
            crate::Op::Close => {
                self.connections.remove(&conn);
                json!({ "status": "ok" })
            }
        })
    }
}

/// Runs [`LOCK_WAIT`] on a connection that analyzes, and says whether the server took it. A server
/// that refuses it, one that speaks Postgres's protocol without its catalog, is analyzed as before,
/// under its own `lock_timeout`.
pub async fn bound_lock_wait(client: &Client) -> bool {
    let bounded = client.batch_execute(LOCK_WAIT).await.is_ok();
    let _ = client.batch_execute(DISCONNECT_CHECK).await;
    bounded
}

/// [`LOCK_WAIT`] run on a new connection, and kept as what a connection that replaces it runs, where
/// the server took it.
async fn lock_wait(client: &Client) -> Option<String> {
    bound_lock_wait(client).await.then(|| LOCK_WAIT.to_string())
}

fn closed(conn: u64) -> Value {
    json!({ "status": "unreachable", "message": format!("connection {conn} is closed") })
}

/// A connection to the database a libpq URL names. Where the URL is the host's bridge to a Unix
/// socket (src/host-url.ts), the connection opens with the bridge's `token`, which is how the bridge
/// knows it from any other local process's, and carries no TLS, which libpq does not use over a
/// Unix socket either.
async fn connect(url: &str, bridge: Option<&str>) -> Result<Started, Value> {
    let Parsed { mut config, check, root, identity: client_cert, unread, .. } = parse(url, &|key| std::env::var(key).ok()).map_err(|message| json!({ "status": "error", "message": message }))?;
    if let Some(message) = refusal(&unread) {
        return Err(json!({ "status": "error", "message": message }));
    }
    // A connection that fails, however it fails, says which of libpq's variables it did not read.
    let note = |mut answer: Value| {
        if let Some(note) = unread_note(&unread) {
            answer["message"] = json!(format!("{}; {note}", answer["message"].as_str().unwrap_or_default()));
        }
        answer
    };
    #[cfg(not(target_family = "wasm"))]
    dsql_login(&mut config).await.map_err(|message| note(json!({ "status": "error", "message": message })))?;
    let identity = client_cert.as_ref().map(|(cert, key, password)| tls::Identity { cert, key, password: *password });
    let timeout = config.get_connect_timeout().copied().unwrap_or(CONNECT_TIMEOUT) + Duration::from_secs(1);
    let each = bridge.is_none().then(|| config.clone());
    let opening = async {
        let Some(token) = bridge else {
            // With no TLS to ask for (`sslmode=disable`, or a Unix socket) no TLS connector is made:
            // tokio-postgres makes one for each host before it reads the mode, and rustls's takes the
            // host for the name the certificate must carry, which a socket's directory is not.
            if config.get_ssl_mode() == SslMode::Disable {
                let (client, connection) = config.connect(tokio_postgres::NoTls).await.map_err(|e| failure(&e))?;
                return Ok(started(client, connection));
            }
            // The TLS settings are read only here, so a certificate file named for TLS that the
            // connection never asks for cannot stop it.
            let mut tls = tls::config(check, root.as_deref(), identity).map_err(|message| json!({ "status": "error", "message": message }))?;
            // Postgres 17 and later refuse a direct TLS connection (`sslnegotiation=direct`) that
            // offers no ALPN protocol `postgresql`; libpq 17 offers it in either negotiation.
            tls.alpn_protocols = vec![b"postgresql".to_vec()];
            let (client, connection) = config.connect(tokio_postgres_rustls::MakeRustlsConnect::new(tls)).await.map_err(|e| failure(&e))?;
            return Ok(started(client, connection));
        };
        let unreachable = |e: std::io::Error| json!({ "status": "unreachable", "message": format!("cannot reach the host's bridge to the socket: {e}") });
        let (host, port) = match (config.get_hosts().first(), config.get_ports().first()) {
            (Some(tokio_postgres::config::Host::Tcp(host)), Some(port)) => (host.clone(), *port),
            _ => return Err(json!({ "status": "error", "message": "the host's bridge names no TCP host and port" })),
        };
        let mut stream = tokio::net::TcpStream::connect((host.as_str(), port)).await.map_err(unreachable)?;
        tokio::io::AsyncWriteExt::write_all(&mut stream, token.as_bytes()).await.map_err(unreachable)?;
        config.ssl_mode(SslMode::Disable);
        let (client, connection) = config.connect_raw(stream, tokio_postgres::NoTls).await.map_err(|e| failure(&e))?;
        Ok(started(client, connection))
    };
    let connecting = async {
        let started: Started = opening.await?;
        // The planner estimates three of the engine's catalog queries above `jit_above_cost`, one in
        // the millions against a default of 100,000, so a server built with JIT compiles them for
        // each statement: about 2.6 seconds, where running them takes 50 milliseconds. A server
        // without the setting refuses it, and then there is nothing to turn off.
        let _ = started.client.batch_execute("set jit = off").await;
        Ok::<Started, Value>(started)
    };
    let outcome = match tokio::time::timeout(timeout, connecting).await {
        Err(_) => Err(json!({ "status": "unreachable", "message": "no answer within the connect timeout" })),
        Ok(Err(answer)) if answer["status"] == "unreachable" => {
            let Some(config) = each else { return Err(note(answer)) };
            let tls = match config.get_ssl_mode() {
                SslMode::Disable => None,
                _ => tls::config(check, root.as_deref(), client_cert.as_ref().map(|(cert, key, password)| tls::Identity { cert, key, password: *password })).ok().map(|mut tls| {
                    tls.alpn_protocols = vec![b"postgresql".to_vec()];
                    tls
                }),
            };
            Err(tokio::time::timeout(timeout, each_address(&config, tls)).await.ok().flatten().unwrap_or(answer))
        }
        Ok(result) => result,
    };
    outcome.map_err(note)
}

/// The login of an Aurora DSQL endpoint, whose password is an IAM token: a URL that names one and
/// carries no password gets a token signed now, for `admin` where it names no user. It is signed
/// again for each connection, since a connection lives for an hour at most and a token for minutes.
/// A password the URL carries is a token someone generated, and is kept.
#[cfg(not(target_family = "wasm"))]
async fn dsql_login(config: &mut Config) -> Result<(), String> {
    if config.get_password().is_some() {
        return Ok(());
    }
    let Some((host, region)) = dsql_region(config) else { return Ok(()) };
    if config.get_user().is_none_or(str::is_empty) {
        config.user(crate::dsql::ADMIN);
    }
    let user = config.get_user().unwrap_or(crate::dsql::ADMIN).to_string();
    // Reading the credentials may run the AWS CLI, which can take a moment.
    let token = tokio::task::spawn_blocking(move || crate::dsql::token_now(&host, &region, &user, &|key| std::env::var(key).ok())).await.map_err(|e| format!("the DSQL login did not finish: {e}"))??;
    config.password(token);
    Ok(())
}

/// What each address of the URL's hosts answers on its own, once a connection to all of them failed.
/// tokio-postgres tries every address and keeps only the last one's error, so an address the network
/// cannot route, as an IPv6 address from a build machine with no IPv6 route, can hide what another
/// address's server answered: a refused login, a TLS setting, a database that does not exist. A
/// server's answer comes first, then each address that answered nothing; `None` where there is only
/// one address, whose error the connection already reported, or where one connects now.
async fn each_address(config: &Config, tls: Option<rustls::ClientConfig>) -> Option<Value> {
    use tokio_postgres::config::Host;
    use tokio_postgres::tls::MakeTlsConnect;
    let ports = config.get_ports();
    let mut targets = Vec::new();
    for i in 0..config.get_hosts().len().max(config.get_hostaddrs().len()) {
        let port = ports.get(i).or(ports.first()).copied().unwrap_or(5432);
        let name = match config.get_hosts().get(i) {
            Some(Host::Tcp(name)) => Some(name.clone()),
            // A Unix socket is one address, which the connection's own error already names.
            Some(_) => return None,
            None => None,
        };
        match (config.get_hostaddrs().get(i), &name) {
            (Some(addr), _) => targets.push((name.clone().unwrap_or_else(|| addr.to_string()), Ok(std::net::SocketAddr::new(*addr, port)))),
            (None, Some(host)) => match tokio::net::lookup_host((host.as_str(), port)).await {
                Ok(addrs) => targets.extend(addrs.map(|addr| (host.clone(), Ok(addr)))),
                Err(e) => targets.push((host.clone(), Err(format!("cannot resolve {host}: {e}")))),
            },
            (None, None) => return None,
        }
    }
    if targets.len() < 2 {
        return None;
    }
    let wait = config.get_connect_timeout().copied().unwrap_or(CONNECT_TIMEOUT);
    let (mut answered, mut silent) = (Vec::new(), Vec::new());
    for (name, addr) in targets {
        let addr = match addr {
            Ok(addr) => addr,
            Err(message) => {
                silent.push(message);
                continue;
            }
        };
        let stream = match tokio::time::timeout(wait, tokio::net::TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(e)) => {
                silent.push(format!("{addr}: error connecting to server: {e}"));
                continue;
            }
            Err(_) => {
                silent.push(format!("{addr}: no answer within the connect timeout"));
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let result = match &tls {
            None => config.connect_raw(stream, tokio_postgres::NoTls).await.map(|_| ()),
            Some(tls) => {
                let connect = MakeTlsConnect::<tokio::net::TcpStream>::make_tls_connect(&mut tokio_postgres_rustls::MakeRustlsConnect::new(tls.clone()), &name).unwrap_or_else(|never| match never {});
                config.connect_raw(stream, connect).await.map(|_| ())
            }
        };
        match result {
            // It connects now, so the connection's own error is the one to report.
            Ok(()) => return None,
            Err(e) if network(&e) => silent.push(format!("{addr}: {}", failure(&e)["message"].as_str().unwrap_or_default())),
            Err(e) => answered.push((addr, failure(&e))),
        }
    }
    let mut messages: Vec<String> = answered.iter().map(|(addr, answer)| format!("{addr}: {}", answer["message"].as_str().unwrap_or_default())).collect();
    messages.extend(silent);
    let mut out = answered.into_iter().next().map_or_else(|| json!({ "status": "unreachable" }), |(_, answer)| answer);
    out["message"] = json!(messages.join("; "));
    Some(out)
}

/// Whether a connection failed before any server answered it: an I/O error on the way (a refused
/// or unroutable address, a reset), not a server's error, a TLS failure or an authentication step.
fn network(e: &tokio_postgres::Error) -> bool {
    if e.as_db_error().is_some() || tls::failed(e) {
        return false;
    }
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        if s.is::<std::io::Error>() {
            return true;
        }
        source = s.source();
    }
    false
}

/// A connection just opened, and what the server reported as it started, which costs no round trip.
struct Started {
    client: Client,
    /// The task that drives the connection: detached unless a [`Driven`] holds it.
    driver: tokio::task::AbortHandle,
    /// `server_version`, as the server writes it.
    version: String,
    /// The session's `DateStyle`: `ISO, MDY`.
    date_style: String,
}

/// The client of a connection just opened, with the server's version and the session's DateStyle
/// from what its startup reported, the connection driven on a task of its own.
fn started<S, T>(client: Client, connection: tokio_postgres::Connection<S, T>) -> Started
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let version = connection.parameter("server_version").unwrap_or_default().to_string();
    let date_style = connection.parameter("DateStyle").unwrap_or_default().to_string();
    let driver = tokio::spawn(async move {
        let _ = connection.await;
    })
    .abort_handle();
    Started { client, driver, version, date_style }
}

/// A libpq URL read: tokio-postgres's configuration, how much of the server's certificate to check,
/// the root certificate file to check it against, and the client certificate to present (its file,
/// its key's, and whether `sslpassword` was given).
struct Parsed {
    config: Config,
    check: Check,
    root: Option<String>,
    identity: Option<(String, String, bool)>,
    /// libpq's variables set for parts the URL leaves out, which the connection does not read.
    unread: Vec<&'static str>,
    /// Whether the URL names no host, so that the connection is to `localhost`.
    local: bool,
}

/// A URL's base without its hosts and ports, its hosts as the URL writes them, and its ports as a
/// comma list in the hosts' order, as a query's `port` takes them. As libpq reads them, a port the
/// URL leaves out of one of several hosts is empty, and the ports are none where the URL writes one
/// host and no port: tokio-postgres reads either as 5432. An `@` in the login or the path is
/// escaped, since tokio-postgres would end the login at the first, where libpq and node-postgres
/// end it at the last.
fn authority(base: &str) -> (String, Vec<String>, Option<String>) {
    let Some((scheme, rest)) = base.split_once("://") else { return (base.to_string(), Vec::new(), None) };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (login, list) = authority.rsplit_once('@').map_or(("", authority), |(login, list)| (login, list));
    let at = if authority.contains('@') { "@" } else { "" };
    let base = format!("{scheme}://{}{at}{}", login.replace('@', "%40"), path.replace('@', "%40"));
    if list.is_empty() {
        return (base, Vec::new(), None);
    }
    let (mut hosts, mut ports) = (Vec::new(), Vec::new());
    for chunk in list.split(',') {
        // An IPv6 address is written in brackets, as `[::1]:5433`.
        let (host, port) = match chunk.strip_prefix('[').and_then(|c| c.split_once(']')) {
            Some((host, rest)) => (host, rest.strip_prefix(':')),
            None => chunk.split_once(':').map_or((chunk, None), |(host, port)| (host, Some(port))),
        };
        // An `&` in a host is escaped, since the host moves into the query.
        hosts.push(host.replace('&', "%26"));
        ports.push(port.unwrap_or(""));
    }
    let ports = (hosts.len() > 1 || ports.iter().any(|p| !p.is_empty())).then(|| ports.join(","));
    (base, hosts, ports)
}

/// The endpoint and region of the Aurora DSQL cluster a connection goes to, where its first host is
/// one (`<id>.dsql.<region>.on.aws`): the URL's, or a query's `host`. Its TLS default, its login and
/// what Reylo Migrate does on it are all decided by this, so that none can name a host the others
/// do not.
fn dsql_region(config: &Config) -> Option<(String, String)> {
    #[cfg(target_family = "wasm")]
    return None;
    #[cfg(not(target_family = "wasm"))]
    match config.get_hosts().first() {
        // A host name's case is no part of it, as DNS reads it.
        Some(tokio_postgres::config::Host::Tcp(host)) => {
            let host = host.to_ascii_lowercase();
            crate::dsql::region(&host).map(String::from).map(|region| (host, region))
        }
        _ => None,
    }
}

/// The endpoint, region and role of the Aurora DSQL cluster a libpq URL connects to, read as a
/// connection reads it (a query's `host` included, `admin` where it names no role);
/// none for any other server, or a URL that cannot be read.
pub fn dsql_endpoint_of(url: &str) -> Option<(String, String, String)> {
    let parsed = parse(url, &|key| std::env::var(key).ok()).ok()?;
    let (host, region) = dsql_region(&parsed.config)?;
    Some((host, region, parsed.config.get_user().unwrap_or("admin").to_string()))
}

/// The region of the Aurora DSQL cluster a libpq URL connects to ([`dsql_endpoint_of`]).
pub fn dsql_region_of(url: &str) -> Option<String> {
    dsql_endpoint_of(url).map(|(_, region, _)| region)
}

/// A libpq URL as tokio-postgres's configuration. The URL alone names the connection: a host it
/// leaves out is `localhost`, where postgres.js connects too, and a user the system's (`USER`, from
/// `env`), as libpq takes one. libpq's own variables (`PGHOST`, `PGDATABASE`, `PGPASSWORD`, …) are
/// never read, since node-postgres, postgres.js and libpq each read their own set of them their own
/// way, so a connection that took them would be one driver's and not another's. Those `env` sets
/// for a part the URL leaves out are named, for a failed connection to say so (`unread`).
fn parse(url: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<Parsed, String> {
    let env = |key: &str| env(key).filter(|v| !v.is_empty());
    let (base, query) = url.split_once('?').unwrap_or((url, ""));
    // Each parameter by its decoded name, and once, at its last value, as libpq and node-postgres
    // read a URL, where tokio-postgres adds a repeated host or port to the ones before it.
    let named: Vec<(String, &str)> = query.split('&').filter(|p| !p.is_empty()).map(|pair| (crate::decode(pair.split_once('=').map_or(pair, |(key, _)| key)), pair)).collect();
    let last = |at: usize| !named[at + 1..].iter().any(|(name, _)| *name == named[at].0);
    let named: Vec<(&str, &str)> = named.iter().enumerate().filter(|(at, _)| last(*at)).map(|(_, (name, pair))| (name.as_str(), *pair)).collect();
    // The URL's own hosts and ports, which the query's replace as libpq's and node-postgres's do:
    // tokio-postgres would add the two together. Each host is a `host` of its own, since
    // tokio-postgres reads a query's `host=a,b` as one host named `a,b`, where libpq reads two.
    let (base, hosts, ports) = authority(base);
    let (mut mode, mut flag, mut root, mut binding, mut cert, mut key_file, mut password) = (None, None, None, None, None, None, false);
    let mut kept = Vec::new();
    if !named.iter().any(|(name, _)| *name == "host") {
        kept.extend(hosts.iter().map(|host| format!("host={host}")));
    }
    if let Some(ports) = ports.filter(|_| !named.iter().any(|(name, _)| *name == "port")) {
        kept.push(format!("port={ports}"));
    }
    for (name, pair) in named {
        let value = pair.split_once('=').map_or("", |(_, value)| value);
        // An `@` in a value is escaped too, as `user=me@tenant`: tokio-postgres would read the URL's
        // login up to it.
        let pair = pair.replace('@', "%40");
        match name {
            "sslmode" => mode = Some(crate::decode(value)),
            "ssl" => flag = Some(crate::decode(value)),
            "sslrootcert" => root = Some(crate::decode(value)),
            "sslcert" => cert = Some(crate::decode(value)),
            "sslkey" => key_file = Some(crate::decode(value)),
            "sslpassword" => password = true,
            "channel_binding" => {
                binding = Some(crate::decode(value));
                kept.push(pair);
            }
            // libpq splits the decoded value, an escaped comma included.
            "host" => kept.extend(value.replace("%2C", ",").replace("%2c", ",").split(',').map(|host| format!("host={}", host.replace('@', "%40")))),
            name if KNOWN.contains(&name) => kept.push(pair),
            _ => {}
        }
    }
    // `ssl` is the spelling of node-postgres and postgres.js, which both let `sslmode` override:
    // `true` or `1` is TLS with the certificate and its name checked, as each driver connects, and
    // dropping it would send the password in plain text to a server the application refuses.
    // node-postgres's `no-verify` checks nothing, and postgres.js reads a mode's name here too.
    let flag = match flag.as_deref() {
        None | Some("" | "false" | "0") => None,
        Some("true" | "1") => Some("verify-full".to_string()),
        Some("no-verify") => Some("require".to_string()),
        Some(mode @ ("disable" | "allow" | "prefer" | "require" | "verify-ca" | "verify-full")) => Some(mode.to_string()),
        Some(other) => return Err(format!("ssl={other} is none of true, false, no-verify and a mode sslmode takes: write sslmode=require, sslmode=verify-ca or sslmode=verify-full")),
    };
    // libpq's variables set for what the URL leaves out, which a failed connection names.
    let mut unread: Vec<&'static str> = Vec::new();
    let mut unread_where = |name: &'static str, left_out: bool| {
        if left_out && env(name).is_some() {
            unread.push(name);
        }
    };
    unread_where("PGSSLMODE", mode.is_none() && flag.is_none());
    unread_where("PGSSLROOTCERT", root.is_none());
    unread_where("PGSSLCERT", cert.is_none());
    unread_where("PGSSLKEY", key_file.is_none());
    let mode = mode.or(flag);
    let mode_given = mode.is_some();
    let identity = match (cert, key_file) {
        (Some(cert), Some(key)) => Some((cert, key, password)),
        (None, None) => None,
        _ => return Err("sslcert and sslkey name a client certificate together: name both".to_string()),
    };
    let system = root.as_deref() == Some("system");
    let file = root.filter(|r| r != "system");
    // As libpq: `sslrootcert=system` makes the default `verify-full`, and a root certificate file
    // makes `require` check the chain like `verify-ca`.
    let (ssl, check) = match mode.as_deref().unwrap_or(if system { "verify-full" } else { "prefer" }) {
        "disable" => (SslMode::Disable, Check::Nothing),
        "allow" | "prefer" => (SslMode::Prefer, Check::Nothing),
        "require" => (SslMode::Require, if system { Check::Full } else if file.is_some() { Check::Chain } else { Check::Nothing }),
        "verify-ca" => (SslMode::Require, if system { Check::Full } else { Check::Chain }),
        "verify-full" => (SslMode::Require, Check::Full),
        other => return Err(format!("sslmode={other} is none of disable, allow, prefer, require, verify-ca and verify-full")),
    };
    // Channel binding needs TLS to bind to.
    let ssl = if binding.as_deref() == Some("require") { SslMode::Require } else { ssl };
    let text = if kept.is_empty() { base.to_string() } else { format!("{base}?{}", kept.join("&")) };
    let mut config: Config = text.parse().map_err(|e: tokio_postgres::Error| format!("cannot read the URL: {e}"))?;
    unread_where("PGHOST", config.get_hosts().is_empty() && config.get_hostaddrs().is_empty());
    unread_where("PGPORT", config.get_ports().is_empty());
    unread_where("PGUSER", config.get_user().is_none_or(str::is_empty));
    unread_where("PGPASSWORD", config.get_password().is_none());
    unread_where("PGDATABASE", config.get_dbname().is_none());
    unread_where("PGOPTIONS", config.get_options().is_none());
    let local = config.get_hosts().is_empty() && config.get_hostaddrs().is_empty();
    if local {
        config.host("localhost");
    }
    // An Aurora DSQL endpoint, as the hosts the connection goes to name it (the URL's or a query's
    // `host`), the one place it is decided: it takes TLS only, with a certificate of Amazon's public
    // roots, so the default is to check it, and a login token never goes over a connection that was
    // not; and its one built-in role is `admin`, which no system user is named after.
    let dsql = dsql_region(&config).is_some();
    // Its login token is signed for its one endpoint, and a connection that fell back to another host
    // would be no DSQL's, though read as one: an endpoint is the URL's only host.
    #[cfg(not(target_family = "wasm"))]
    if config.get_hosts().len() > 1 && config.get_hosts().iter().any(|h| matches!(h, tokio_postgres::config::Host::Tcp(name) if crate::dsql::region(&name.to_ascii_lowercase()).is_some())) {
        return Err("the URL names an Aurora DSQL endpoint beside other hosts: a DSQL cluster is reached at its one endpoint, so name it alone".to_string());
    }
    let (ssl, check) = if dsql && !mode_given && file.is_none() && !system { (SslMode::Require, Check::Full) } else { (ssl, check) };
    #[cfg(not(target_family = "wasm"))]
    if dsql && config.get_user().is_none_or(str::is_empty) {
        config.user(crate::dsql::ADMIN);
    }
    // An empty user is none, as libpq reads `postgres://:secret@h/d`: the system's, as libpq takes one.
    if config.get_user().is_none_or(str::is_empty) {
        if let Some(user) = env("USER").or_else(|| env("USERNAME")) {
            config.user(user);
        }
    }
    // WASI has sockets for TCP and UDP alone: a Unix socket is opened by the host, which bridges it
    // over TCP (src/host-url.ts), so one that reaches the component is refused by name.
    #[cfg(target_family = "wasm")]
    for host in config.get_hosts() {
        let tokio_postgres::config::Host::Tcp(name) = host;
        if name.starts_with('/') {
            return Err(format!("host={name} is a Unix socket's directory, which this engine cannot open: connect over TCP, as host=localhost"));
        }
    }
    // libpq asks for no TLS over a Unix socket, whatever sslmode says, and a socket's directory is
    // no name a certificate could carry: where every host is a socket, the connection has none.
    #[cfg(unix)]
    let ssl = if !config.get_hosts().is_empty() && config.get_hosts().iter().all(|h| matches!(h, tokio_postgres::config::Host::Unix(_))) { SslMode::Disable } else { ssl };
    config.ssl_mode(ssl);
    if config.get_connect_timeout().is_none() {
        config.connect_timeout(CONNECT_TIMEOUT);
    }
    // The variables in libpq's order, as a reader looks for them.
    const ORDER: [&str; 10] = ["PGHOST", "PGPORT", "PGUSER", "PGPASSWORD", "PGDATABASE", "PGOPTIONS", "PGSSLMODE", "PGSSLROOTCERT", "PGSSLCERT", "PGSSLKEY"];
    unread.sort_by_key(|name| ORDER.iter().position(|o| o == name));
    Ok(Parsed { config, check, root: file, identity, unread, local })
}

/// What a connection that failed says of libpq's variables set for parts its URL leaves out, which
/// Reylo never reads: how to name each in the URL's query instead, as the parameter that names its
/// part, which holds a socket's directory or a TLS file as well as a host or a database. The engine
/// knows neither where its URL came from nor, behind the bridge to a Unix socket, its whole query,
/// so it names the parameters alone.
fn unread_note(unread: &[&str]) -> Option<String> {
    let (last, rest) = unread.split_last()?;
    let names = if rest.is_empty() { last.to_string() } else { format!("{} and {last}", rest.join(", ")) };
    let (verb, them) = if rest.is_empty() { ("is", "it") } else { ("are", "them") };
    fn parameter(name: &str) -> &str {
        match name {
            "PGHOST" => "host",
            "PGPORT" => "port",
            "PGUSER" => "user",
            "PGPASSWORD" => "password",
            "PGDATABASE" => "dbname",
            "PGOPTIONS" => "options",
            other => &other[2..],
        }
    }
    let pairs: Vec<String> = unread.iter().map(|name| format!("{}=${{{name}}}", parameter(name).to_ascii_lowercase())).collect();
    Some(format!("{names} {verb} set, and Reylo reads the connection from its URL alone: add {them} to its query, as {} (direct_url in .reylo.yaml can name the variables)", pairs.join("&")))
}

/// libpq's variables that choose which server, role, database or schema a connection reaches.
const TARGET: [&str; 5] = ["PGHOST", "PGPORT", "PGUSER", "PGDATABASE", "PGOPTIONS"];

/// Why a URL is refused before it connects: it leaves out a part one of libpq's variables names,
/// one that chooses where the connection goes, so it would reach somewhere other than where libpq
/// and the drivers that read the variable would, and a migration would run there. A password or a
/// TLS setting it leaves out chooses nothing: a connection that needs one fails, and says so.
fn refusal(unread: &[&str]) -> Option<String> {
    unread.iter().any(|name| TARGET.contains(name)).then(|| unread_note(unread)).flatten()
}

/// What pg_dump's environment holds for a URL once every one of libpq's variables is removed from
/// it, so that it reaches what the engine's connection does: `localhost` for a URL with no host,
/// where libpq would take the default Unix socket, and the system's user for one with no user.
pub fn libpq_defaults(url: &str) -> Result<Vec<(&'static str, String)>, String> {
    let Parsed { config, local, .. } = parse(url, &|key| std::env::var(key).ok())?;
    let mut defaults: Vec<_> = local.then(|| ("PGHOST", "localhost".to_string())).into_iter().collect();
    defaults.extend(config.get_user().map(|user| ("PGUSER", user.to_string())));
    Ok(defaults)
}

/// What a failed call means to the host: a refused login (class 28), a database that cannot be
/// reached (no answer from the server, class 08, or a FATAL error such as a database that does not
/// exist), a TLS handshake that failed (a setting to fix), or the server's error for what it was
/// asked, with the character it points at where it points at one, which a host of the engine's own
/// analysis hands back to it: the engine reads a SQL function's body by where the server says a
/// name in it is no column.
fn failure(e: &tokio_postgres::Error) -> Value {
    match e.as_db_error() {
        Some(d) => {
            let code = d.code().code();
            // Aurora DSQL refuses a login token as a connection failure (08006): one it would not
            // take for the role, or one signed by an identity that may not connect as it.
            let dsql_refused = code == "08006" && d.message() == "unable to accept connection, access denied";
            if dsql_refused {
                return json!({ "status": "refused", "code": code, "message": "Aurora DSQL refused the login token: the AWS identity it was signed with may not connect as this role (dsql:DbConnectAdmin for admin, dsql:DbConnect and an `aws iam grant` for another), or the token expired" });
            }
            let status = if code.starts_with("28") {
                "refused"
            } else if code.starts_with("08") || matches!(d.parsed_severity(), Some(tokio_postgres::error::Severity::Fatal | tokio_postgres::error::Severity::Panic)) {
                "unreachable"
            } else {
                "error"
            };
            let mut out = json!({ "status": status, "message": d.message(), "code": code });
            if let Some(tokio_postgres::error::ErrorPosition::Original(position)) = d.position() {
                out["position"] = json!(position);
            }
            out
        }
        None => {
            // The driver's own words, with the operating system's reason under them.
            let mut message = e.to_string();
            let mut source = std::error::Error::source(e);
            while let Some(s) = source {
                let text = s.to_string();
                if !message.contains(&text) {
                    message = format!("{message}: {text}");
                }
                source = s.source();
            }
            json!({ "status": if tls::failed(e) { "error" } else { "unreachable" }, "message": message })
        }
    }
}

#[cfg(test)]
mod tests {
    /// A FATAL at the connection's start is a database that cannot be reached, whatever language the
    /// server names its severity in.
    #[test]
    fn a_fatal_error_in_another_language_is_unreachable() {
        let url = crate::clients::tokio_postgres::tests::refusing(false, &[(b'S', "ВАЖНО"), (b'V', "FATAL"), (b'C', "3D000"), (b'M', "база данных \"app\" не существует")]);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let error = runtime.block_on(tokio_postgres::connect(&url, tokio_postgres::NoTls)).err().expect("refused");
        assert_eq!(super::failure(&error)["status"], "unreachable");
    }

    /// On the server `REYLO_TEST_PG` names: a request for a table's columns alone, asked on a session
    /// before and after statements analyzed whole there, changes no analysis, a write's errors and
    /// what it may do included, and answers the columns a whole analysis of it gives.
    #[test]
    fn a_request_for_the_columns_alone_changes_no_analysis_beside_it_on_a_session() {
        let Ok(base) = std::env::var("REYLO_TEST_PG") else {
            eprintln!("skipped: REYLO_TEST_PG is not set");
            return;
        };
        let t = format!("reylo_columns_{}", std::process::id());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (setup, _) = super::open(&base).await.expect("the test server");
            setup
                .batch_execute(&format!(
                    "drop view if exists {t}_v; drop table if exists {t}; \
                     create table {t} (id int primary key, email text not null unique, parent int references {t}(id), placed date); \
                     comment on column {t}.email is 'Where to write'; \
                     create function {t}_touch() returns trigger language plpgsql as $$ begin return new; end $$; \
                     create trigger {t}_touch before insert on {t} for each row execute function {t}_touch(); \
                     create view {t}_v as select t.id, p.email from {t} t left join {t} p on p.id = t.parent"
                ))
                .await
                .unwrap();
            let probes = [format!("select * from public.{t}"), format!("select * from public.{t}_v"), "select null::pg_catalog.int4 as v".to_string()];
            let statements = [format!("select id, email from {t} where id = $1"), format!("insert into {t} (id, email) values ($1, $2) returning id"), format!("delete from {t} where id = $1"), probes[0].clone()];
            fn read(value: impl serde::Serialize) -> serde_json::Value {
                serde_json::to_value(value).unwrap()
            }
            let mut fresh = Vec::new();
            for sql in probes.iter().chain(&statements) {
                fresh.push(read(&super::Session::open(&base).await.expect("the test server").analyze(sql).await.expect("analyzed")));
            }
            let (fresh_probes, fresh_statements) = fresh.split_at(probes.len());
            // The columns alone first, then the statements; and the statements first, then the columns.
            for columns_first in [true, false] {
                let mut session = super::Session::open(&base).await.expect("the test server");
                let mut columns = Vec::new();
                if columns_first {
                    for probe in &probes {
                        columns.push(session.columns(probe).await.expect("the columns"));
                    }
                }
                for (sql, fresh) in statements.iter().zip(fresh_statements) {
                    assert_eq!(&read(&session.analyze(sql).await.expect("analyzed")), fresh, "{sql}");
                }
                if !columns_first {
                    for probe in &probes {
                        columns.push(session.columns(probe).await.expect("the columns"));
                    }
                }
                for ((probe, columns), fresh) in probes.iter().zip(columns).zip(fresh_probes) {
                    assert_eq!((read(&columns.columns), read(&columns.diagnostics)), (fresh["columns"].clone(), fresh["diagnostics"].clone()), "{probe}");
                }
            }
            setup.batch_execute(&format!("drop view {t}_v; drop table {t}; drop function {t}_touch()")).await.unwrap();
        });
    }

    /// The DateStyle error ([`super::held_to_iso`]) turns on the session's style, which the schema's
    /// fingerprint reads, so an entry that holds the error goes when the style does.
    #[test]
    fn the_schema_fingerprint_reads_the_date_style_the_program_reports_on() {
        assert!(crate::engines::postgres::schema_fingerprint::QUERY.contains("current_setting('DateStyle'"));
    }

    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn an_analysis_refuses_supabases_transaction_pooler_alone() {
        let refusal = transaction_pooler("postgresql://postgres.abc:p%40ss@AWS-1-us-east-1.pooler.supabase.com:6543/postgres?sslmode=require").expect("the transaction pooler");
        assert!(refusal.starts_with("AWS-1-us-east-1.pooler.supabase.com:6543 is Supabase's transaction pooler"), "{refusal}");
        assert!(!refusal.contains("p@ss") && !refusal.contains("p%40ss"), "{refusal}");
        assert!(transaction_pooler("postgresql://postgres.abc:x@aws-1-us-east-1.pooler.supabase.com.:6543/postgres").is_some(), "the host's absolute form");
        // Its session pooler, the direct connection, and another host's port 6543 take an analysis.
        for url in [
            "postgresql://postgres.abc:x@aws-1-us-east-1.pooler.supabase.com:5432/postgres",
            "postgresql://postgres:x@db.abc.supabase.co:5432/postgres",
            "postgresql://postgres.abc:x@db.abc.supabase.co:6543/postgres",
            "postgresql://u@my-pooler.example.com:6543/app",
            "postgresql://u@pooler.supabase.com.example.com:6543/app",
            "postgresql://u@127.0.0.1:6543/app",
        ] {
            assert_eq!(transaction_pooler(url), None, "{url}");
        }
    }

    #[test]
    fn a_url_keeps_what_tokio_postgres_reads_and_reads_the_tls_parameters_itself() {
        let Parsed { config, check, root, identity, .. } = parse("postgres://app:p%40ss@db.example.com:5433/app?sslmode=verify-ca&sslrootcert=%2Ftmp%2Froot.pem&sslcert=%2Ftmp%2Fc.pem&sslkey=%2Ftmp%2Fc.key&sslpassword=x&application_name=x", &no_env).unwrap();
        assert_eq!(config.get_ssl_mode(), SslMode::Require);
        assert_eq!(check, Check::Chain);
        assert_eq!(root.as_deref(), Some("/tmp/root.pem"));
        assert_eq!(identity, Some(("/tmp/c.pem".to_string(), "/tmp/c.key".to_string(), true)));
        assert_eq!(config.get_application_name(), Some("x"));
        assert_eq!(config.get_password(), Some(&b"p@ss"[..]));
        assert_eq!(config.get_connect_timeout(), Some(&CONNECT_TIMEOUT));
        assert!(parse("postgres://h/d?sslcert=c.pem", &no_env).is_err());
    }

    #[test]
    fn the_querys_hosts_and_ports_replace_the_urls_as_libpq_reads_them() {
        use tokio_postgres::config::Host;
        let hosts = |url: &str, env: &dyn Fn(&str) -> Option<String>| {
            let Parsed { config, .. } = parse(url, env).unwrap();
            (config.get_hosts().to_vec(), config.get_ports().to_vec(), config.get_dbname().map(String::from))
        };
        let tcp = |name: &str| Host::Tcp(name.to_string());
        // The query's host alone, and the URL's port kept where the query names none.
        assert_eq!(hosts("postgres://u@localhost:5433/d?host=db.internal", &no_env), (vec![tcp("db.internal")], vec![5433], Some("d".to_string())));
        #[cfg(unix)]
        assert_eq!(hosts("postgres://u@localhost/d?host=/var/run/postgresql", &no_env).0, vec![Host::Unix("/var/run/postgresql".into())]);
        // The query's port alone, for the URL's one host.
        assert_eq!(hosts("postgres://u@h/d?port=6543", &no_env), (vec![tcp("h")], vec![6543], Some("d".to_string())));
        // A port the URL leaves out is 5432's, whatever PGPORT says.
        let env = |key: &str| (key == "PGPORT").then(|| "6544".to_string());
        assert!(hosts("postgres://u@h/d", &env).1.is_empty());
        // Several hosts, their ports in order, an IPv6 address, and a host without a port.
        assert_eq!(hosts("postgres://u@a:1,[::1]:2,b/d", &no_env), (vec![tcp("a"), tcp("::1"), tcp("b")], vec![1, 2, 5432], Some("d".to_string())));
        // Several hosts from the query, each its own; several from the URL with no port keep 5432, as libpq's do.
        assert_eq!(hosts("postgres://u@/d?host=a,b&port=1,2", &no_env).0, vec![tcp("a"), tcp("b")]);
        assert_eq!(hosts("postgres://u@a,b/d", &env).1, vec![5432, 5432]);
        // An `@` in the password without a host, or in the database's name, and an escaped comma in a host's list.
        let Parsed { config, .. } = parse("postgres://u:p@ss@/my@db?host=%2Fa%2C%2Fb", &no_env).unwrap();
        assert_eq!((config.get_password(), config.get_dbname(), config.get_hosts().len()), (Some(&b"p@ss"[..]), Some("my@db"), 2));
        // An empty `user=` is the system's user.
        assert_eq!(parse("postgres://h/d?user=", &|key| match key { "PGUSER" => Some("ci".to_string()), "USER" => Some("me".to_string()), _ => None }).unwrap().config.get_user(), Some("me"));
        // An `@` in the password or in a value, written unescaped.
        let Parsed { config, .. } = parse("postgres://u:p@ss@h/d?user=me@tenant", &no_env).unwrap();
        assert_eq!((config.get_hosts(), config.get_password(), config.get_user()), (&[tcp("h")][..], Some(&b"p@ss"[..]), Some("me@tenant")));
        // A repeated parameter is its last, and a parameter's name is read decoded.
        assert_eq!(hosts("postgres://u@/d?host=a&port=1&host=b&dbname=x&%64bname=y", &no_env), (vec![tcp("b")], vec![1], Some("y".to_string())));
        assert_eq!(hosts("postgres://u@/d?%68ost=c", &no_env).0, vec![tcp("c")]);
        #[cfg(unix)]
        assert_eq!(hosts("postgres://u@%2Ftmp%2Fpg&dev/d", &no_env).0, vec![Host::Unix("/tmp/pg&dev".into())]);
        let Parsed { config, .. } = parse("postgres://u@h/d?%73slmode=disable", &no_env).unwrap();
        assert_eq!(config.get_ssl_mode(), SslMode::Disable);
    }

    #[test]
    fn the_url_alone_names_the_connection_and_libpqs_variables_are_never_read() {
        let env = |key: &str| match key {
            "PGHOST" => Some("db.internal".to_string()),
            "PGPORT" => Some("6543".to_string()),
            "PGUSER" => Some("ci".to_string()),
            "PGPASSWORD" => Some("secret".to_string()),
            "PGDATABASE" => Some("app".to_string()),
            "PGSSLMODE" => Some("require".to_string()),
            "PGOPTIONS" => Some("-c search_path=tenant".to_string()),
            _ => None,
        };
        // Each driver reads its own set of libpq's variables its own way, so the engine reads none:
        // a URL that leaves everything out connects to localhost, as the system's user.
        let with_user = |key: &str| if key == "USER" { Some("me".to_string()) } else { env(key) };
        let Parsed { config, unread, .. } = parse("postgres:///", &with_user).unwrap();
        assert_eq!(config.get_hosts(), &[tokio_postgres::config::Host::Tcp("localhost".to_string())]);
        assert!(config.get_ports().is_empty());
        assert_eq!((config.get_user(), config.get_password(), config.get_dbname(), config.get_options()), (Some("me"), None, None, None));
        assert_eq!(config.get_ssl_mode(), SslMode::Prefer);
        // What the URL leaves out and a variable sets, which a failed connection names, in libpq's order.
        assert_eq!(unread, ["PGHOST", "PGPORT", "PGUSER", "PGPASSWORD", "PGDATABASE", "PGOPTIONS", "PGSSLMODE"]);
        assert_eq!(unread_note(&unread).unwrap(), "PGHOST, PGPORT, PGUSER, PGPASSWORD, PGDATABASE, PGOPTIONS and PGSSLMODE are set, and Reylo reads the connection from its URL alone: add them to its query, as host=${PGHOST}&port=${PGPORT}&user=${PGUSER}&password=${PGPASSWORD}&dbname=${PGDATABASE}&options=${PGOPTIONS}&sslmode=${PGSSLMODE} (direct_url in .reylo.yaml can name the variables)");
        // A part the URL names is no variable's to name.
        let Parsed { config, unread, .. } = parse("postgres://u:p@h:1/d?sslmode=disable&options=-c%20x%3D1", &env).unwrap();
        assert_eq!((config.get_user(), config.get_ports(), config.get_ssl_mode()), (Some("u"), &[1u16][..], SslMode::Disable));
        assert!(unread.is_empty());
        assert_eq!(unread_note(&["PGSSLROOTCERT"]).unwrap(), "PGSSLROOTCERT is set, and Reylo reads the connection from its URL alone: add it to its query, as sslrootcert=${PGSSLROOTCERT} (direct_url in .reylo.yaml can name the variables)");
        assert_eq!(unread_note(&[]), None);
        // A URL is refused where a variable would choose a different server, role, database or
        // schema than it does, and only a failed connection names a password or a TLS file.
        assert_eq!(refusal(&["PGPASSWORD", "PGDATABASE"]), unread_note(&["PGPASSWORD", "PGDATABASE"]));
        for name in TARGET {
            assert!(refusal(&[name]).is_some(), "{name}");
        }
        assert_eq!(refusal(&["PGPASSWORD", "PGSSLMODE", "PGSSLROOTCERT", "PGSSLCERT", "PGSSLKEY"]), None);
        // An empty user is none, and the system's.
        assert_eq!(parse("postgres://:p@h/d", &with_user).unwrap().config.get_user(), Some("me"));
        let Parsed { config, local, .. } = parse("postgres:///d", &|key| (key == "USER").then(|| "me".to_string())).unwrap();
        assert_eq!((config.get_hosts(), config.get_user(), local), (&[tokio_postgres::config::Host::Tcp("localhost".to_string())][..], Some("me"), true));
        // A host the URL names, in its authority, its query or as an address, is no default.
        for url in ["postgres://h/d", "postgres:///d?host=%2Ftmp", "postgres:///d?hostaddr=127.0.0.1"] {
            assert!(!parse(url, &no_env).unwrap().local, "{url}");
        }
    }

    #[test]
    fn pg_dump_takes_the_engines_defaults() {
        // pg_dump would take the default Unix socket where the engine connects to localhost.
        assert!(libpq_defaults("postgres:///d").unwrap().contains(&("PGHOST", "localhost".to_string())));
        assert_eq!(libpq_defaults("postgres://u@h/d").unwrap(), [("PGUSER", "u".to_string())]);
        assert_eq!(libpq_defaults("postgres://u@/d?host=%2Ftmp").unwrap(), [("PGUSER", "u".to_string())]);
    }

    #[test]
    fn the_tls_modes_check_what_libpq_checks() {
        let check = |url: &str| parse(url, &no_env).map(|p| (p.config.get_ssl_mode(), p.check)).unwrap();
        assert_eq!(check("postgres://h/d"), (SslMode::Prefer, Check::Nothing));
        assert_eq!(check("postgres://h/d?sslmode=disable"), (SslMode::Disable, Check::Nothing));
        assert_eq!(check("postgres://h/d?sslmode=require"), (SslMode::Require, Check::Nothing));
        assert_eq!(check("postgres://h/d?sslmode=require&sslrootcert=r.pem"), (SslMode::Require, Check::Chain));
        assert_eq!(check("postgres://h/d?sslmode=verify-full"), (SslMode::Require, Check::Full));
        assert_eq!(check("postgres://h/d?sslrootcert=system"), (SslMode::Require, Check::Full));
        assert_eq!(check("postgres://h/d?channel_binding=require"), (SslMode::Require, Check::Nothing));
        assert!(parse("postgres://h/d?sslmode=sometimes", &no_env).is_err());
    }

    #[test]
    fn a_statement_whose_dates_the_session_writes_in_another_style_is_an_error() {
        use reylo_engine_core::api::Column;
        use reylo_engine_core::types::{DateTimeType, DateType, Field, InstantType, Kind, RangeType, Slot, Type};
        let date = || Type::new(Kind::Date(DateType::default()));
        let analysis = |columns: Vec<Type>, style: &str| {
            let sql = "select placed_at, n from orders";
            let mut a = reylo_engine_core::analysis::bare_of(sql, reylo_engine_core::dialect::Dialect::Postgres, Vec::new());
            a.columns = columns.into_iter().enumerate().map(|(i, ty)| Column::new(format!("c{i}"), ty, false)).collect();
            held_to_iso(&a.columns, &mut a.diagnostics, sql, style);
            a.diagnostics.iter().map(|d| (d.code, d.start, d.length, d.message.clone())).collect::<Vec<_>>()
        };
        // The ISO style, whatever the order of its fields, and a session that reported none.
        for style in ["ISO, MDY", "ISO, DMY", "iso, ymd", ""] {
            assert!(analysis(vec![date()], style).is_empty(), "{style}");
        }
        // Another style: an error over the statement, naming the first such column and the style.
        let found = analysis(vec![Type::integer(32), date()], "SQL, DMY");
        assert_eq!(found.iter().map(|(code, start, length, _)| (*code, *start, *length)).collect::<Vec<_>>(), [(DATE_STYLE, 0, 31)]);
        assert!(found[0].3.starts_with("Column \"c1\" holds a date or a time, which this database writes in the SQL style (its DateStyle is SQL, DMY,"), "{}", found[0].3);
        // A timestamp, a timestamptz, and each inside an array, a range or a row value.
        let inside: Vec<Type> = vec![
            Type::new(Kind::DateTime(DateTimeType::default())),
            Type::new(Kind::Instant(InstantType::default())),
            Type::array(Slot::non_null(date())),
            Type::new(Kind::Range(RangeType { subtype: Box::new(date()) })),
            Type::structure(vec![Field::new("d", date(), true)]),
        ];
        for ty in inside {
            assert_eq!(analysis(vec![ty.clone()], "German, DMY").len(), 1, "{ty:?}");
        }
        // JSON is ISO's text under every style, and a statement with no date has nothing to say.
        assert!(analysis(vec![Type::json(), Type::json_of(Slot::non_null(date())), Type::string(), Type::integer(64)], "Postgres, MDY").is_empty());
    }

    #[test]
    fn ssl_is_read_as_node_postgres_and_postgres_js_read_it() {
        let check = |url: &str| parse(url, &no_env).map(|p| (p.config.get_ssl_mode(), p.check)).unwrap();
        // TLS with the certificate and its name checked, as both drivers connect.
        assert_eq!(check("postgres://h/d?ssl=true"), (SslMode::Require, Check::Full));
        assert_eq!(check("postgres://h/d?ssl=1"), (SslMode::Require, Check::Full));
        assert_eq!(check("postgres://h/d?ssl=no-verify"), (SslMode::Require, Check::Nothing));
        assert_eq!(check("postgres://h/d?ssl=require"), (SslMode::Require, Check::Nothing));
        assert_eq!(check("postgres://h/d?ssl=verify-ca&sslrootcert=r.pem"), (SslMode::Require, Check::Chain));
        // `false` asks for nothing, and `sslmode` overrides it, in the URL and not from the environment.
        assert_eq!(check("postgres://h/d?ssl=false"), (SslMode::Prefer, Check::Nothing));
        assert_eq!(check("postgres://h/d?ssl=true&sslmode=disable"), (SslMode::Disable, Check::Nothing));
        assert_eq!(check("postgres://h/d?sslmode=require&ssl=true"), (SslMode::Require, Check::Nothing));
        let env = |key: &str| (key == "PGSSLMODE").then(|| "disable".to_string());
        assert_eq!(parse("postgres://h/d?ssl=true", &env).unwrap().config.get_ssl_mode(), SslMode::Require);
        assert_eq!(parse("postgres://h/d", &env).unwrap().config.get_ssl_mode(), SslMode::Prefer);
        assert!(parse("postgres://h/d?ssl=sometimes", &no_env).is_err_and(|e| e.contains("sslmode=verify-full")));
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn an_aurora_dsql_endpoint_is_known_by_the_host_the_connection_goes_to() {
        let read = |url: &str, env: &dyn Fn(&str) -> Option<String>| parse(url, env).map(|p| (p.config.get_ssl_mode(), p.check, p.config.get_user().map(String::from), dsql_region(&p.config).map(|(_, r)| r))).unwrap();
        let dsql = (SslMode::Require, Check::Full, Some("admin".to_string()), Some("us-east-1".to_string()));
        // The URL's host and a query's `host`: each is checked over TLS and signed for as admin.
        assert_eq!(read("postgres://abc123.dsql.us-east-1.on.aws/postgres", &no_env), dsql);
        assert_eq!(read("postgres://ABC123.DSQL.US-EAST-1.ON.AWS/postgres", &no_env), dsql);
        // An endpoint is named alone, or the connection could fall back to a host that is no DSQL's.
        assert!(parse("postgres://abc123.dsql.us-east-1.on.aws,db.example.com/postgres", &no_env).is_err_and(|e| e.contains("Aurora DSQL endpoint beside other hosts")));
        assert!(parse("postgres:///postgres?host=db.example.com,abc123.dsql.us-east-1.on.aws", &no_env).is_err());
        assert_eq!(read("postgres:///postgres?host=abc123.dsql.us-east-1.on.aws", &no_env), dsql);
        // libpq's variables name no host, a DSQL one neither.
        assert_eq!(read("postgres:///postgres", &|key| (key == "PGHOST").then(|| "abc123.dsql.us-east-1.on.aws".to_string())).3, None);
        // A query's `host` replaces the URL's, so the host the connection goes to decides, either way.
        assert_eq!(read("postgres://db.example.com/postgres?host=abc123.dsql.us-east-1.on.aws", &no_env), dsql);
        assert_eq!(read("postgres://abc123.dsql.us-east-1.on.aws/postgres?host=db.example.com", &no_env).3, None);
        // A mode the URL states is kept, and any other server is no DSQL endpoint.
        assert_eq!(read("postgres://abc123.dsql.us-east-1.on.aws/postgres?sslmode=require", &no_env).1, Check::Nothing);
        assert_eq!(read("postgres://u@db.example.com/postgres", &no_env), (SslMode::Prefer, Check::Nothing, Some("u".to_string()), None));
    }

    /// On the server `REYLO_TEST_PG` names: a write reads every row of each table whose foreign key
    /// it checks, where no index on the key's columns serves the check, through cascades and
    /// partitions, as the window's plans and a plan alone both say.
    #[test]
    fn a_write_reads_every_row_of_each_table_whose_foreign_key_it_checks_unless_an_index_serves_the_key() {
        let Ok(base) = std::env::var("REYLO_TEST_PG") else {
            eprintln!("skipped: REYLO_TEST_PG is not set");
            return;
        };
        let s = format!("reylo_keys_{}", std::process::id());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (setup, _) = super::open(&base).await.expect("the test server");
            setup
                .batch_execute(&format!(
                    "drop schema if exists {s} cascade; create schema {s}; set search_path = {s}; \
                     create table users (id int8 primary key, email text not null unique, handle text unique, code int8 generated always as (id * 10) stored unique); \
                     create table children (id int8 primary key, user_id int8 references users); \
                     create table posts (id int8 primary key, author text references users (email) on delete cascade on update cascade); \
                     create index on posts (author); \
                     create table comments (id int8 primary key, post_id int8 references posts); \
                     create table sparse (id int8 primary key, user_id int8 references users); \
                     create index on sparse (user_id) where user_id is not null; \
                     create table handles (id int8 primary key, handle text references users (handle)); \
                     create table codes (id int8 primary key, code int8 references users (code)); \
                     create table orgs (id int8 primary key) partition by range (id); \
                     create table orgs_1 partition of orgs for values from (0) to (100); \
                     create table orgs_2 partition of orgs for values from (100) to (200); \
                     create table events (id int8, org_id int8 references orgs) partition by range (id); \
                     create table events_1 partition of events for values from (0) to (100); \
                     create table events_2 partition of events for values from (100) to (200); \
                     create index on events_1 (org_id); \
                     create table regions (id int8 primary key) partition by range (id); \
                     create table regions_a partition of regions for values from (0) to (100) partition by hash (id); \
                     create table regions_a1 partition of regions_a for values with (modulus 2, remainder 0); \
                     create table regions_a2 partition of regions_a for values with (modulus 2, remainder 1); \
                     create table regions_b partition of regions for values from (100) to (200); \
                     create table stores (id int8 primary key, region_id int8 references regions); \
                     create table tags (id int8 primary key, name text); create table retired (id int8 primary key); \
                     create table retired_uses (id int8 primary key, retired_id int8 references retired); \
                     create rule tags_renamed as on update to tags do also delete from retired where id = old.id; \
                     create table gifts (id int8 primary key); create table gift_uses (id int8 primary key, gift_id int8 references gifts on update cascade); \
                     create view open_gifts as select * from gifts; \
                     create rule gifts_reissued as on delete to open_gifts do instead update gifts set id = -id where id = old.id; \
                     create table flags (id int8 primary key); create table flag_uses (id int8 primary key, flag_id int8 references flags); \
                     create view people as select id as uid, email, handle from users"
                ))
                .await
                .unwrap();
            // A key Postgres never checks, which it takes from Postgres 18 on.
            let enforces = setup.query_one("select current_setting('server_version_num')::int >= 180000", &[]).await.unwrap().get::<_, bool>(0);
            if enforces {
                setup.batch_execute(&format!("create table {s}.unchecked (id int8 primary key, user_id int8 references {s}.users not enforced)")).await.unwrap();
            }
            // A key whose trigger for deletes is disabled, which still checks its updates.
            setup
                .batch_execute(&format!(
                    "do $$ declare t name; begin select tgname into t from pg_catalog.pg_trigger where tgrelid = '{s}.flags'::regclass and tgfoid = '\"RI_FKey_noaction_del\"'::regproc; \
                     execute format('alter table {s}.flags disable trigger %I', t); end $$"
                ))
                .await
                .unwrap();
            // A delete's `SET NULL (…)`, from Postgres 15 on, changes only the columns it names.
            let partial = setup.query_one("select current_setting('server_version_num')::int >= 150000", &[]).await.unwrap().get::<_, bool>(0);
            if partial {
                setup
                    .batch_execute(&format!(
                        "create table {s}.members (tenant_id int8, id int8, primary key (tenant_id, id)); \
                         create table {s}.notes (id int8 primary key, tenant_id int8 unique, author_id int8, foreign key (tenant_id, author_id) references {s}.members on delete set null (author_id)); \
                         create table {s}.note_tags (id int8 primary key, tenant_id int8 references {s}.notes (tenant_id))"
                    ))
                    .await
                    .unwrap();
            }
            let key = |table: &str, columns: &str, references: &str| format!("Postgres reads every row of {table}: no index serves its foreign key to {references} on {columns}");
            let deleted = vec![key("comments", "post_id", "posts"), key("children", "user_id", "users"), key("codes", "code", "users"), key("handles", "handle", "users")];
            let mut cases: Vec<(String, Vec<String>)> = vec![
                (format!("delete from {s}.flags where id = $1"), vec![]),
                (format!("update {s}.flags set id = $1 where id = $2"), vec![key("flag_uses", "flag_id", "flags")]),
                // Every key referring to the table, the one a partial index on the key serves and
                // the indexed one aside, and the key of the table a cascade deletes from.
                (format!("delete from {s}.users where id = $1"), deleted.clone()),
                (format!("merge into {s}.users u using (select $1::int8 as id) v on u.id = v.id when matched then delete"), deleted),
                // An update checks the keys on the columns it changes, a generated one's included,
                // and an update's cascade changes the key of its own table's rows in turn.
                (format!("update {s}.users set email = $1 where id = $2"), vec![]),
                (format!("update {s}.users set id = $1 where id = $2"), vec![key("children", "user_id", "users"), key("codes", "code", "users")]),
                (format!("insert into {s}.users (id, email) values ($1, $2) on conflict (email) do update set handle = excluded.handle"), vec![key("handles", "handle", "users")]),
                // An update through a view sets the table's columns its own name.
                (format!("update {s}.people set handle = $1 where uid = $2"), vec![key("handles", "handle", "users")]),
                (format!("insert into {s}.users (id, email) values ($1, $2) on conflict (email) do nothing"), vec![]),
                (format!("select id from {s}.users where id = $1"), vec![]),
                // A rule's delete, which the statement's own text doesn't hold.
                (format!("update {s}.tags set name = $1 where id = $2"), vec![key("retired_uses", "retired_id", "retired")]),
                // A rule's update, whose columns the statement's text doesn't name, may change any key.
                (format!("delete from {s}.open_gifts where id = $1"), vec![key("gift_uses", "gift_id", "gifts")]),
                // A partitioned table's key, checked in each partition of the table that refers to
                // it, one of which has no index; and the copy of the key on each partition of the
                // table it refers to, at every level, which is that key.
                (format!("delete from {s}.orgs where id = $1"), vec![key("events", "org_id", "orgs")]),
                (format!("delete from {s}.orgs_2 where id = $1"), vec![key("events", "org_id", "orgs")]),
                (format!("delete from {s}.regions where id = $1"), vec![key("stores", "region_id", "regions")]),
                (format!("delete from {s}.regions_a2 where id = $1"), vec![key("stores", "region_id", "regions")]),
            ];
            if partial {
                // The notes' tenant stays, so the note tags' key, on it alone, is never checked.
                cases.push((format!("delete from {s}.members where tenant_id = $1 and id = $2"), vec![]));
            }
            let messages = |planned: &crate::scans::Report| planned.scans.iter().map(|scan| scan.message("Postgres")).collect::<Vec<_>>();
            for indexed in [false, true] {
                if indexed {
                    setup.batch_execute(&format!("create index on {s}.children (user_id); create index on {s}.comments (post_id); create index on {s}.handles (handle); create index on {s}.codes (code); create index on {s}.events_2 (org_id); create index on {s}.stores (region_id); create index on {s}.retired_uses (retired_id); create index on {s}.gift_uses (gift_id); create index on {s}.flag_uses (flag_id)")).await.unwrap();
                }
                let mut session = super::Session::open(&base).await.expect("the test server");
                let mut known = super::Known::default();
                for (sql, found) in &cases {
                    let analysis = session.analyze(sql).await.expect("analyzed");
                    assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
                    let expected: &[String] = if indexed { &[] } else { found };
                    let alone = session.scan_report(sql, &analysis, None).await.expect("planned");
                    assert_eq!((messages(&alone).as_slice(), alone.unchecked.as_deref()), (expected, None), "{sql}");
                    let windowed = session.scan_report(sql, &analysis, Some(&mut known)).await.expect("planned");
                    assert_eq!(messages(&windowed), messages(&alone), "{sql}");
                    let host = session.scans(sql, &analysis).await.unwrap();
                    assert!(host.scans.is_empty() && host.unchecked.is_none(), "{sql}: {host:?}");
                    assert_eq!(host.reads, alone.reads, "{sql}");
                    assert_eq!(session.scans_known(sql, &analysis, &mut known).await.unwrap(), host, "{sql}");
                }
            }
            // Postgres checks a key as its table's owner, with no row-level security: a role that
            // row-level security applies to on a key's table plans no check of it, and one that may
            // not read a key's table or reach its schema gets an error of that key's own; each is
            // said of the statement, and its other keys are checked as before.
            let role = format!("{s}_app");
            setup
                .batch_execute(&format!(
                    "drop index {s}.children_user_id_idx; create role {role} login; grant usage on schema {s} to {role}; grant select, delete on {s}.users to {role}; \
                     grant select on {s}.children, {s}.posts, {s}.comments, {s}.sparse, {s}.codes to {role}; alter table {s}.codes enable row level security; \
                     create schema {s}_audit; create table {s}_audit.audit (id int8 primary key, user_id int8 references {s}.users); grant select on {s}_audit.audit to {role}"
                ))
                .await
                .unwrap();
            let (scheme, rest) = base.split_once("://").unwrap();
            let url = format!("{scheme}://{role}@{}", rest.split_once('@').map_or(rest, |(_, host)| host));
            let mut session = super::Session::open(&url).await.expect("the test server, as the role");
            let sql = format!("delete from {s}.users where id = $1");
            let analysis = session.analyze(&sql).await.expect("analyzed");
            let planned = session.scan_report(&sql, &analysis, None).await.expect("planned");
            assert!(session.scans(&sql, &analysis).await.unwrap().unchecked.is_none());
            assert_eq!(messages(&planned), [key("children", "user_id", "users")]);
            assert_eq!(planned.unchecked.as_deref(), Some("for the foreign key from codes to users: connect as a role that can read codes without row-level security, such as its owner"));
            drop(session);
            setup.batch_execute(&format!("drop schema {s}_audit cascade; drop schema {s} cascade; drop owned by {role}; drop role {role}")).await.unwrap();
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_socket_connects_without_tls_as_libpq_does() {
        let mode = |url: &str| parse(url, &no_env).unwrap().config.get_ssl_mode();
        assert_eq!(mode("postgres://u@/d?host=/tmp"), SslMode::Disable);
        assert_eq!(mode("postgres://u@/d?host=/tmp&sslmode=require"), SslMode::Disable);
        assert_eq!(mode("postgres://u@db.example.com/d"), SslMode::Prefer);
        // PGHOST names no socket: the URL alone does.
        let env = |key: &str| (key == "PGHOST").then(|| "/var/run/postgresql".to_string());
        assert_eq!(parse("postgres:///d", &env).unwrap().config.get_ssl_mode(), SslMode::Prefer);
    }
}
