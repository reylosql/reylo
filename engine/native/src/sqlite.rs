//! The SQLite program: the database file opened read-only over rusqlite, its schema and the
//! functions of the SQLite the program carries read by the engine's catalog queries, and each
//! statement analyzed by the replay loop of `reylo-engine`, which prepares it inside the engine's own
//! SQLite and keeps the connection's answers between statements. Preparing each statement on the
//! app's own SQLite drivers too is the host's (src/sqlite-drivers.ts): they are the app's, not the
//! engine's.

use crate::Program;
use crate::clients::rusqlite::{self as answers, Describe};
use crate::scans::{Finding, Planned, Report, Scope, SqliteChecks};
use crate::{AnswerCache, Failure};
use reylo_engine_core::api::Analysis;
use reylo_engine_core::types::StatementKind;
use rusqlite::{Connection as Db, OpenFlags};
use serde_json::{json, Value};
use std::collections::HashMap;

#[derive(Default)]
pub struct Sqlite {
    connections: HashMap<u64, Connection>,
    next: u64,
}

/// A database file, opened afresh for each request, for each window of requests sent together
/// ([`Connection::run`]), or for each window of requests a run carries a connection through
/// ([`Lease`]), so that each reads the file as it is then: a connection kept open would keep the
/// schema it read first (see `open`).
struct Connection {
    file: File,
    /// The engine's answers, kept between statements as the loader's session keeps them.
    answers: AnswerCache<Describe>,
    /// What the host lists beside the functions of the SQLite here, as rows of `FUNCTIONS_QUERY`:
    /// the app's own engines, by a function each has alone ([`engine_functions`]).
    functions: Vec<Vec<Value>>,
}

impl Connection {
    /// The analyses of statements sent together, in their order, each planned where `plans` asks and
    /// SQLite found nothing wrong with it ([`plan`]), as each would be answered alone. They share a
    /// connection to the file, which parses its schema once, and which each statement takes through
    /// the checks of a new one ([`File::reopen`]), where the statement before left it ([`reusable`]).
    fn run(&mut self, sql: &[&str], plans: Option<Scope>) -> Vec<Result<(Analysis, Option<Report>), Failure>> {
        let mut kept = None;
        sql.iter()
            .map(|text| {
                let (result, next) = self.analyze(kept.take(), text, plans);
                kept = next;
                result
            })
            .collect()
    }

    /// One statement's analysis, read through `kept` where it is given ([`File::reopen`]), and its
    /// plan where `plans` asks and SQLite found nothing wrong with it; with the connection it read
    /// through, where the next request may read through it too ([`reusable`]).
    fn analyze(&mut self, kept: Option<Db>, sql: &str, plans: Option<Scope>) -> (Result<(Analysis, Option<Report>), Failure>, Option<Db>) {
        let db = match self.file.reopen(kept) {
            Ok(db) => db,
            Err(e) => return (Err(Failure::Unreachable(e.to_string())), None),
        };
        let analysis = match answers::analyze_with(&db, sql, &mut self.answers, &self.functions) {
            Ok(analysis) => analysis,
            Err(e) => return (Err(Failure::Error(e.to_string())), None),
        };
        let planned = plans.filter(|_| analysis.diagnostics.is_empty()).map(|scope| plan(&db, &analysis, scope));
        let next = reusable(&db, planned.is_some().then_some(&analysis)).then_some(db);
        (Ok((analysis, planned)), next)
    }

    /// The schema's fingerprint and its stamp as `db` reads them ([`schema`]), with the functions
    /// listed beside the file's folded in: every analysis reads them, so they name its entries too.
    fn schema(&self, db: &Db) -> rusqlite::Result<crate::Schema> {
        let schema = schema(db)?;
        if self.functions.is_empty() {
            return Ok(schema);
        }
        Ok(crate::Schema::of(&[vec![json!(schema.fingerprint)], vec![Value::from(self.functions.iter().map(|row| Value::from(row.clone())).collect::<Vec<_>>())]], schema.stamp))
    }
}

/// Whether the connection a request just read the file through may be given to the next request
/// ([`File::reopen`]), which reads through it what a new connection would: one outside a
/// transaction, where no plan prepared the statement `prepared` was analyzed as, or the statement
/// is a query or a write. SQLite runs some commands as it prepares them, and a PRAGMA's flag
/// (`foreign_keys`, `automatic_index`) would change every later plan. A request that failed gives
/// its connection to none.
fn reusable(db: &Db, prepared: Option<&Analysis>) -> bool {
    db.is_autocommit() && prepared.is_none_or(|analysis| matches!(analysis.kind, Some(StatementKind::Select | StatementKind::Insert | StatementKind::Update | StatementKind::Delete)))
}

/// A connection to a session's file carried from one request of a run to the next, as a window of
/// statements sent together shares one ([`Connection::run`]): each request takes it through the
/// checks of a new connection ([`File::reopen`]) and leaves it where the next may read through it
/// too ([`reusable`]), so the schema is parsed again only where it changed. Its owner lets it go
/// once the window is done ([`Lease::continues`]) and between windows, so that the file is held for
/// a few statements at most: a connection open on a file in WAL mode holds it shared, which keeps
/// the log the app's last connection would remove and makes a process that locks the file for
/// itself wait. A lease given to another session than the one it read for gives that one a new
/// connection. Internal to the CLI.
#[doc(hidden)]
#[derive(Default)]
pub struct Lease {
    kept: Option<Db>,
    /// The session whose file `kept` reads ([`Session::id`]); none is 0.
    session: u64,
    /// How many statements were analyzed through it.
    analyzed: usize,
}

impl Lease {
    /// The connection the lease holds for `session`'s file, given up where it held one for another.
    fn take(&mut self, session: &Session) -> Option<Db> {
        if self.session != session.id {
            *self = Lease { kept: None, session: session.id, analyzed: 0 };
        }
        self.kept.take()
    }

    /// Whether another statement may be analyzed through it: fewer than [`WINDOW`](crate::WINDOW) were.
    pub fn continues(&self) -> bool {
        self.analyzed < crate::WINDOW
    }

    /// `sql`'s analysis, as [`Session::analyze`] answers it.
    pub fn analyze(&mut self, session: &mut Session, sql: &str) -> Result<Analysis, Failure> {
        let kept = self.take(session);
        self.analyzed += 1;
        let (result, next) = session.connection.analyze(kept, sql, None);
        self.kept = next;
        result.map(|(analysis, _)| analysis)
    }

    /// The plan of the statement analyzed as `analysis`, as [`Session::scans`] answers it.
    pub fn scans(&mut self, session: &mut Session, analysis: &Analysis) -> Result<Planned, Failure> {
        self.report(session, analysis, Scope::Statement).map(Report::into_plan)
    }

    /// The CLI asks SQLite which index serves each foreign key check in the program.
    #[doc(hidden)]
    pub fn scan_report(&mut self, session: &mut Session, analysis: &Analysis) -> Result<Report, Failure> {
        self.report(session, analysis, Scope::WithKeys)
    }

    fn report(&mut self, session: &mut Session, analysis: &Analysis, scope: Scope) -> Result<Report, Failure> {
        let db = session.connection.file.reopen(self.take(session)).map_err(|e| Failure::Unreachable(e.to_string()))?;
        let planned = plan(&db, analysis, scope);
        self.kept = reusable(&db, Some(analysis)).then_some(db);
        Ok(planned)
    }

    /// The schema's fingerprint, as [`Session::schema`] answers it.
    pub fn schema(&mut self, session: &mut Session) -> Result<crate::Schema, Failure> {
        let db = session.connection.file.reopen(self.take(session)).map_err(|e| Failure::Unreachable(e.to_string()))?;
        let schema = session.connection.schema(&db).map_err(|e| Failure::Error(e.to_string()))?;
        self.kept = reusable(&db, None).then_some(db);
        Ok(schema)
    }
}

/// A database file as a connection reads it (`File::open`).
struct File {
    /// The file's path, which its copies are made from.
    path: String,
    /// The SQLite URI it opens by, where its URL sets options ([`reylo_engine_core::url::sqlite_target`]).
    uri: Option<String>,
    /// Whether the URI may open the file `immutable`, which tells SQLite that nothing changes it, so
    /// that a connection never reads a change made since it opened: none is given again. An option
    /// of that name, whatever its value, may, and so may one whose name SQLite decodes first.
    #[cfg(not(target_family = "wasm"))]
    immutable: bool,
    /// Whether another process held the file the last time: the next request reads a copy at once.
    #[cfg(not(target_family = "wasm"))]
    held: std::cell::Cell<bool>,
    /// Where the copies of a held file are made, from the first time it is held to the connection's close.
    #[cfg(not(target_family = "wasm"))]
    copies: std::cell::RefCell<Option<Copies>>,
    /// Where the path led, its links resolved, and how the file there stood ([`stood`]), as the last
    /// connection to the file itself opened it.
    #[cfg(not(target_family = "wasm"))]
    led: std::cell::RefCell<Option<(std::path::PathBuf, Stood)>>,
}

/// The statements of one command line's run against a database file, opened as the program's are
/// ([`Connection::run`]), which keeps the engine's answers between them.
pub struct Session {
    connection: Connection,
    /// The version of the SQLite that types the statements, as `3.54.1`: the engine's own, not
    /// the one that reads the file here.
    pub version: String,
    /// Which session of the process this is, from 1, which a [`Lease`] holds a connection for.
    id: u64,
}

impl Session {
    /// The database file `target` names, as the project's URL names it (`sqliteTarget` in
    /// src/project.ts), for the app of the project at or above `project`.
    pub fn open(target: &str, project: &std::path::Path) -> Result<Session, crate::Failure> {
        static OPENED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let file = File::new(target);
        file.open().map_err(|e| crate::Failure::Unreachable(e.to_string()))?;
        Ok(Session {
            connection: Connection { file, answers: AnswerCache::until_cleared(), functions: engine_functions(project) },
            version: crate::engines::sqlite::sqlite_tree::version().to_string(),
            id: OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
        })
    }

    /// Drops the answers kept from earlier statements, for a caller that outlives a schema change.
    pub fn forget(&mut self) {
        self.connection.answers.clear();
    }

    /// `sql`'s analysis, read through a new connection to the file: a run that carries one from a
    /// request to the next analyzes through [`Lease::analyze`].
    pub fn analyze(&mut self, sql: &str) -> Result<Analysis, Failure> {
        Lease::default().analyze(self, sql)
    }

    /// The analyses of statements read together, each with its plan, through one connection to the
    /// file where they can ([`Connection::run`]), where each statement alone would open the file for
    /// its analysis and again for its plan. Internal to the CLI.
    #[doc(hidden)]
    pub fn analyze_window(&mut self, sql: &[&str]) -> Vec<Result<(Analysis, Option<Planned>), Failure>> {
        self.connection.run(sql, Some(Scope::Statement)).into_iter().map(|r| r.map(|(a, plan)| (a, plan.map(Report::into_plan)))).collect()
    }

    /// Like [`Session::analyze_window`], including the CLI's foreign key checks.
    #[doc(hidden)]
    pub fn analyze_window_with_reports(&mut self, sql: &[&str]) -> Vec<Result<(Analysis, Option<Report>), Failure>> {
        self.connection.run(sql, Some(Scope::WithKeys))
    }

    /// Runs one catalog query on a new connection to this database file and returns its rows as JSON values.
    pub fn query(&mut self, sql: &str) -> Result<Vec<Vec<Value>>, crate::Failure> {
        let db = self.connection.file.open().map_err(|e| Failure::Unreachable(e.to_string()))?;
        answers::rows(&db, sql, &[]).map_err(|e| Failure::Error(e.message))
    }

    /// The file's catalog, read by `read` through a [`Catalog`]: one connection to the file, opened
    /// as any other is ([`File::open`]), with answers of its own, so that the file is opened and its
    /// schema parsed once rather than for each statement. No transaction outlives a statement, so a
    /// writer waits on the read no longer than on one of its statements; in WAL mode the connection's
    /// shared lock holds off, for the whole read, only what takes the file whole (a switch out of WAL,
    /// a connection in exclusive locking mode, the last connection's removal of the log). A read is
    /// of the file its connection opened, whole, and of one version of its schema: it stands where
    /// the schema's stamp, read on that connection, has not moved since the read began. One the stamp
    /// moved under, or that met another connection's lock (which `read` lets end it, as every reader
    /// of a catalog does: `is_connection_failure` in schema.rs), is made again over a new connection,
    /// which reads the file as it now stands (through a copy where another process holds it), at most
    /// [`CATALOG_READS`] times; the last returns its own result, or that the schema changed under it.
    pub(crate) fn catalog<T>(&mut self, mut read: impl FnMut(&mut Catalog<'_>) -> Result<T, Failure>) -> Result<T, Failure> {
        for attempt in 1..=CATALOG_READS {
            let again = attempt < CATALOG_READS;
            let db = self.connection.file.open().map_err(|e| Failure::Unreachable(e.to_string()))?;
            let mut catalog = Catalog { db, answers: AnswerCache::until_cleared(), functions: &self.connection.functions };
            let outcome = catalog.stamp().and_then(|began| {
                // The stamp is read from the file's header, which leaves alone the schema SQLite
                // parsed at the open, and a pragma such as `index_list` answers from that schema,
                // unchecked, where it finds nothing: a statement of the schema's own has SQLite parse
                // it again where it moved before the stamp, whatever statements `read` sends.
                catalog.query("select count(*) from sqlite_schema")?;
                let read = read(&mut catalog);
                Ok((read, catalog.stamp()? == began))
            });
            match outcome {
                Ok((Err(Failure::Locked(_)), _)) | Err(Failure::Locked(_)) if again => continue,
                Ok((read, true)) => return read,
                Ok((_, false)) if again => continue,
                Ok((_, false)) => return Err(Failure::Error(format!("the schema changed during each of {CATALOG_READS} reads of it"))),
                Err(failure) => return Err(failure),
            }
        }
        unreachable!("the last read returns")
    }

    /// The tables the statement reads every row of where an index could narrow the read ([`plan`]),
    /// read through a new connection, as [`Session::analyze`] reads.
    pub fn scans(&mut self, analysis: &Analysis) -> Result<Planned, Failure> {
        Lease::default().scans(self, analysis)
    }

    /// The schema's fingerprint, with the project's SQLite engine functions folded in as `Op::Schema`
    /// does, read through a new connection, as [`Session::analyze`] reads.
    pub fn schema(&mut self) -> Result<crate::Schema, crate::Failure> {
        Lease::default().schema(self)
    }
}

/// How many times [`Session::catalog`] reads a catalog: changes that end before the last read begins,
/// as a migration's commits come in a burst, leave it standing.
const CATALOG_READS: usize = 3;

/// One read of a database file's catalog ([`Session::catalog`]): its queries and analyses, over one
/// connection.
pub(crate) struct Catalog<'a> {
    db: Db,
    /// The answers of this read's analyses, read over its connection, and kept for no other.
    answers: AnswerCache<Describe>,
    /// The functions the session lists beside those of the SQLite here (`Connection::functions`).
    functions: &'a [Vec<Value>],
}

impl Catalog<'_> {
    /// A catalog query's rows.
    pub(crate) fn query(&mut self, sql: &str) -> Result<Vec<Vec<Value>>, Failure> {
        answers::rows(&self.db, sql, &[]).map_err(failure)
    }

    /// A statement's analysis, as [`Session::analyze`] answers it, its catalog queries answered over
    /// this read's connection.
    pub(crate) fn analyze(&mut self, sql: &str) -> Result<Analysis, Failure> {
        answers::analyze_with(&self.db, sql, &mut self.answers, self.functions).map_err(|e| match e {
            crate::ReplayError::Host(e) => failure(e),
            e => Failure::Error(e.to_string()),
        })
    }

    /// The schema's stamp, as [`schema`] reads it.
    fn stamp(&self) -> Result<i64, Failure> {
        self.db.query_row(crate::engines::sqlite::schema_fingerprint::STAMP_QUERY, [], |row| row.get(0)).map_err(|e| failure(answers::host_error(e)))
    }
}

/// A catalog read's failure: a lock, which a read made again may not meet, as one
/// ([`Failure::Locked`]).
fn failure(e: crate::HostError) -> Failure {
    match e.kind {
        crate::HostErrorKind::Locked => Failure::Locked(e.message),
        _ => Failure::Error(e.message),
    }
}

/// The tables the statement analyzed as `analysis` reads every row of where an index could narrow
/// the read ([`crate::scans::sqlite`]), from the programs SQLite compiles for its rewritten text
/// (its own, and one for each trigger it fires and each foreign key action it takes), which
/// `explain` lists without running them. A statement the SQLite here won't compile (one that calls
/// a function only the app's driver has) is unchecked, with SQLite's error.
fn plan(db: &Db, analysis: &Analysis, scope: Scope) -> Report {
    let target = analysis.tables.as_ref().and_then(|t| t.write.first()).map(String::as_str);
    match sqlite_scans(db, &analysis.rewritten.sql, scope, target) {
        Ok(scans) => Report { scans, ..Default::default() },
        Err(e) => {
            // The message alone: an input error's own text repeats the whole statement.
            let message = match e {
                rusqlite::Error::SqlInputError { msg, .. } => msg,
                other => other.to_string(),
            };
            Report { unchecked: Some(format!("with an error: {message}")), ..Default::default() }
        }
    }
}

/// [`plan`]'s scans, or SQLite's error.
fn sqlite_scans(db: &Db, sql: &str, scope: Scope, target: Option<&str>) -> rusqlite::Result<Vec<Finding>> {
    // Its parameters, unbound, plan as nulls: the program is the same for any value.
    let nulls = |stmt: &rusqlite::Statement<'_>| rusqlite::params_from_iter(std::iter::repeat_n(rusqlite::types::Null, stmt.parameter_count()));
    let mut explain = db.prepare(&format!("explain {sql}"))?;
    let mut rows = explain.query(nulls(&explain))?;
    let mut ops = Vec::new();
    let mut checks = SqliteChecks::default();
    let mut program = 0;
    let mut opened = HashMap::new();
    while let Some(row) = rows.next()? {
        let op = crate::scans::Op { addr: row.get(0)?, opcode: row.get(1)?, p1: row.get(2)?, p2: row.get(3)?, p3: row.get(4)? };
        if op.addr == 0 && !ops.is_empty() {
            program += 1;
        }
        if matches!(op.opcode.as_str(), "OpenRead" | "OpenWrite") {
            opened.entry((op.p3, op.p2)).or_insert(program);
        }
        if matches!(op.opcode.as_str(), "Eq" | "Ne" | "Lt" | "Le" | "Gt" | "Ge") {
            if let Some(coll) = row.get_ref(5)?.as_str().ok().and_then(comparison_collation) {
                checks.comparisons.insert((program, op.addr), coll.to_string());
            }
        }
        ops.push(op);
    }
    // The plans of the programs its triggers and foreign key actions run follow its own, in
    // `explain`'s order, for the columns of their automatic indexes.
    let automatic = || -> rusqlite::Result<Vec<Vec<String>>> {
        db.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_TRIGGER_EQP, true)?;
        let mut plan = db.prepare(&format!("explain query plan {sql}"))?;
        // A row that opens a trigger's plan may have no detail.
        let details: Vec<Option<String>> = plan.query_map(nulls(&plan), |row| row.get(3))?.collect::<rusqlite::Result<_>>()?;
        Ok(crate::scans::sqlite_automatic(&details.into_iter().flatten().collect::<Vec<_>>()))
    };
    // A foreign key's check, in any program, is a loop that counts against the statement's keys.
    let checks_keys = scope == Scope::WithKeys && ops.iter().any(|o| o.opcode == "FkCounter");
    crate::scans::sqlite_reading(&ops, scope, automatic, || {
        scan_catalog(db, &opened, checks_keys, &mut checks)?;
        if !checks.cast_indexes.is_empty() && sql.as_bytes().windows(4).any(|w| w.eq_ignore_ascii_case(b"cast")) {
            // Only the first program came from this SQL. A trigger can
            // open unrelated tables with the same column and cast.
            let main: std::collections::HashSet<_> = opened.iter().filter(|(_, p)| **p == 0).filter_map(|(root, _)| checks.catalog.roots.get(root)).map(|b| &b.table).collect();
            let tables = checks.catalog.roots.values().filter(|b| !b.index && main.contains(&b.table));
            checks.casts = crate::schema::sqlite_filter_casts(sql, tables, target);
        }
        Ok(checks)
    })
}

/// EXPLAIN prints a comparison's P4 as the first 18 bytes of the collation name
/// and the encoding. A possibly truncated name can't rule out an index.
fn comparison_collation(p4: &str) -> Option<&str> {
    let (name, encoding) = p4.rsplit_once('-')?;
    (!name.is_empty() && name.len() < 18 && matches!(encoding, "8" | "16LE" | "16BE")).then_some(name)
}

/// What each root page of each database holds ([`crate::scans::SqliteCatalog`]), its columns in
/// the order its records keep them: an index's as `pragma_index_xinfo` lists them; a table's in
/// their order but for the columns it computes on read (`VIRTUAL`), which no record holds, and a
/// table `WITHOUT ROWID`'s as its primary key's index keeps them, the key first; and where the
/// programs check a foreign key (`checks_keys`), each table's keys, asked of SQLite whether an index serves
/// each one's check where the programs open the table it refers to ([`key_lookup`]). Only the
/// tables the programs open, their indexes and keys are read. `opened` names the first program
/// to open each root page, by database and page number.
fn scan_catalog(db: &Db, opened: &HashMap<(i64, i64), usize>, checks_keys: bool, checks: &mut SqliteChecks) -> rusqlite::Result<()> {
    let catalog = &mut checks.catalog;
    let databases: Vec<(i64, String)> = db.prepare("select seq, name from pragma_database_list")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    for (seq, schema) in databases {
        let quoted = format!("\"{}\"", schema.replace('"', "\"\""));
        // A covering index can supply a stored expression even when the SQL
        // only names a view column and the program has no Cast instruction.
        let objects: Vec<(String, String, String, i64, Option<String>)> = db
            .prepare(&format!("select type, name, tbl_name, rootpage, case when type = 'index' then sql end from {quoted}.sqlite_schema where rootpage > 0"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let tables: std::collections::HashSet<&String> = objects.iter().filter(|(_, _, _, root, _)| opened.contains_key(&(seq, *root))).map(|(_, _, table, _, _)| table).collect();
        for (kind, object, table, root, ddl) in objects.iter().filter(|(_, _, table, _, _)| tables.contains(table)).cloned() {
            let mut index_columns = |index: &str, partial: bool| -> rusqlite::Result<Vec<String>> {
                let mut statement = db.prepare("select coalesce(name, ''), coll, cid from pragma_index_xinfo(?1, ?2) order by seqno")?;
                let mut rows = statement.query([index, &schema])?;
                let mut columns = Vec::new();
                let expressions = std::cell::OnceCell::new();
                while let Some(row) = rows.next()? {
                    let name: String = row.get(0)?;
                    let cid: i64 = row.get(2)?;
                    let cast = ddl
                        .as_deref()
                        .filter(|_| cid == -2)
                        .and_then(|ddl| expressions.get_or_init(|| crate::schema::sqlite_index_casts(ddl)).get(columns.len()))
                        .and_then(Option::as_ref);
                    if let Some((column, expr)) = cast {
                        checks.stored_casts.insert((seq, root, columns.len()), (column.clone(), expr.clone()));
                        if columns.is_empty() && !partial {
                            checks.cast_indexes.entry(table.clone()).or_default().push((column.clone(), expr.clone(), row.get(1)?));
                        }
                    }
                    if columns.is_empty() && !name.is_empty() && !partial {
                        match row.get_ref(1)?.as_str().ok().filter(|s| !s.is_empty()) {
                            Some(coll) => checks.collated.entry(table.clone()).or_default().push((name.clone(), coll.to_string())),
                            None => catalog.leading.entry(table.clone()).or_default().push(name.clone()),
                        }
                    }
                    columns.push(name);
                }
                Ok(columns)
            };
            let columns: Vec<String> = if kind == "index" {
                // A partial index serves only the rows its WHERE keeps.
                let partial: bool = db.prepare("select coalesce((select partial from pragma_index_list(?1, ?2) where name = ?3), 0)")?.query_row([&table, &schema, &object], |r| r.get(0))?;
                index_columns(&object, partial)?
            } else {
                let pk: Option<String> = db.prepare("select name from pragma_index_list(?1, ?2) where origin = 'pk'")?.query_map([&table, &schema], |r| r.get(0))?.next().transpose()?;
                let without_rowid: bool = db.prepare("select coalesce((select wr from pragma_table_list(?1) where schema = ?2), 0)")?.query_row([&table, &schema], |r| r.get(0))?;
                let table_columns: Vec<(String, i64, i64)> = db.prepare("select name, hidden, pk from pragma_table_xinfo(?1, ?2) order by cid")?.query_map([&table, &schema], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
                // A WITHOUT ROWID table is its primary index. Other primary indexes
                // have their own sqlite_schema row; only a rowid has no index.
                match pk {
                    Some(index) if without_rowid => index_columns(&index, false)?,
                    _ => {
                        if let Some((first, _, _)) = table_columns.iter().find(|(_, _, pos)| *pos == 1).filter(|_| pk.is_none()) {
                            catalog.leading.entry(table.clone()).or_default().push(first.clone());
                        }
                        table_columns.iter().filter(|(_, hidden, _)| *hidden != 2).chain(table_columns.iter().filter(|(_, hidden, _)| *hidden == 2)).map(|(name, _, _)| name.clone()).collect()
                    }
                }
            };
            catalog.roots.insert((seq, root), crate::scans::Btree { table, columns, index: kind == "index" });
        }
        for table in tables.iter().copied().filter(|_| checks_keys) {
            let mut keys: Vec<(i64, Vec<String>, String, Vec<Option<String>>)> = Vec::new();
            for row in db.prepare("select id, \"table\", \"from\", \"to\" from pragma_foreign_key_list(?1, ?2) order by id, seq")?.query_map([table, &schema], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?)))? {
                let (id, parent, from, to) = row?;
                match keys.last_mut().filter(|(at, _, _, _)| *at == id) {
                    Some((_, columns, _, targets)) => {
                        columns.push(from);
                        targets.push(to);
                    }
                    None => keys.push((id, vec![from], parent, vec![to])),
                }
            }
            let keys = keys.into_iter().map(|(_, columns, references, targets)| {
                let lookup = tables.iter().any(|t| t.eq_ignore_ascii_case(&references)).then(|| key_lookup(db, &schema, table, &columns, &references, &targets)).flatten();
                crate::scans::SqliteKey { columns, references, lookup }
            });
            checks.foreign_keys.insert(table.clone(), keys.collect());
        }
    }
    Ok(())
}

/// Whether SQLite can look the rows of `child` that refer to a row of `parent` up by an index, as
/// the check of the key on `columns` does, with the parent's columns `targets` (none for its
/// primary key's), in the database `schema`: asked of SQLite's own plan of the lookup,
/// with the parent first, whose collation and affinity the check compares by, and the lookup
/// made selective, so that an index that can serve it is used whatever the table's statistics.
/// An index SQLite builds for the statement, or a skip-scan, is no lookup. None where the key
/// can't be asked of, as one whose parent is gone.
fn key_lookup(db: &Db, schema: &str, child: &str, columns: &[String], parent: &str, targets: &[Option<String>]) -> Option<bool> {
    let quote = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
    let targets: Vec<String> = match targets.iter().cloned().collect::<Option<Vec<_>>>() {
        Some(targets) => targets,
        None => db.prepare("select name from pragma_table_info(?1, ?2) where pk > 0 order by pk").ok()?.query_map([parent, schema], |r| r.get(0)).ok()?.collect::<rusqlite::Result<_>>().ok()?,
    };
    if targets.len() != columns.len() {
        return None;
    }
    let tests: Vec<String> = columns.iter().zip(&targets).map(|(column, target)| format!("likelihood(p.{} = c.{}, 0.0)", quote(target), quote(column))).collect();
    let sql = format!("explain query plan select 1 from {}.{} as p not indexed cross join {0}.{} as c where {}", quote(schema), quote(parent), quote(child), tests.join(" and "));
    let details: Vec<String> = db.prepare(&sql).ok()?.query_map([], |r| r.get(3)).ok()?.collect::<rusqlite::Result<_>>().ok()?;
    Some(details.iter().any(|d| d.starts_with("SEARCH c USING ") && !d.contains(" AUTOMATIC ") && !d.contains("ANY(")))
}

/// What names this program's analyses in `reylo/.cache/` beside the statement and the schema
/// ([`Program::fingerprint`]), whichever host writes them (this program for the type check, or a
/// Rust build): the engine's and this crate's sources, and the functions of the SQLite that reads
/// the file, which decide what a statement may call (`FUNCTIONS_QUERY`) and differ from one build
/// of SQLite to another, so that a host with another SQLite keeps analyses of its own.
pub fn cache_fingerprint() -> &'static str {
    static FINGERPRINT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FINGERPRINT.get_or_init(|| {
        let functions = Db::open_in_memory().ok().and_then(|db| answers::rows(&db, crate::engines::sqlite::sqlite::FUNCTIONS_QUERY, &[]).ok());
        let mut functions = functions.unwrap_or_default();
        functions.sort_by_key(|row| Value::from(row.clone()).to_string());
        crate::cache_fingerprint(crate::engines::sqlite::FINGERPRINT, &[crate::fnv(serde_json::to_string(&functions).unwrap_or_default().as_bytes())])
    })
}

/// The schema's fingerprint and its stamp, read over `db` in one transaction, as every host reads
/// them, so that each reads the entries the others write ([`crate::Schema`],
/// [`crate::engines::sqlite::schema_fingerprint`]).
pub fn schema(db: &Db) -> rusqlite::Result<crate::Schema> {
    db.execute_batch("begin")?;
    let read = (|| -> rusqlite::Result<crate::Schema> {
        let stamp: i64 = db.query_row(crate::engines::sqlite::schema_fingerprint::STAMP_QUERY, [], |row| row.get(0))?;
        let mut stmt = db.prepare(crate::engines::sqlite::schema_fingerprint::QUERY)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((0..4)
                    .map(|i| match row.get_ref(i) {
                        Ok(rusqlite::types::ValueRef::Integer(n)) => json!(n),
                        Ok(rusqlite::types::ValueRef::Text(t)) => json!(String::from_utf8_lossy(t)),
                        _ => Value::Null,
                    })
                    .collect::<Vec<Value>>())
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(crate::Schema::of(&rows, Some(stamp)))
    })();
    let _ = db.execute_batch("commit");
    read
}

impl Program for Sqlite {
    fn call(&self, request: &str) -> String {
        reylo_engine_core::api::call::<crate::engines::sqlite::Sqlite>(request)
    }

    fn fingerprint(&self) -> String {
        cache_fingerprint().to_string()
    }

    /// Runs of one connection, planned alike (`together` in lib.rs), share a connection to the file
    /// ([`Connection::run`]). Those of a connection that is closed are answered each in turn, as such.
    async fn serve_runs(&mut self, requests: &[Value]) -> Option<Vec<Value>> {
        let first = requests.first()?;
        let c = self.connections.get_mut(&first["conn"].as_u64().unwrap_or(0))?;
        let sql: Vec<&str> = requests.iter().map(|request| request["sql"].as_str().unwrap_or_default()).collect();
        Some(c.run(&sql, crate::plans(first).then_some(Scope::WithKeys)).into_iter().map(answered).collect())
    }

    async fn serve(&mut self, request: &Value) -> Option<Value> {
        let op = crate::Op::of(request)?;
        let id = request["conn"].as_u64().unwrap_or(0);
        let sql = request["sql"].as_str().unwrap_or_default();
        Some(match op {
            // The host passes the file the project names, a path or a SQLite URI with options (`sqliteTarget` in src/project.ts).
            crate::Op::Open => {
                let file = File::new(request["url"].as_str().unwrap_or_default());
                match file.open() {
                    Ok(_) => {
                        self.next += 1;
                        // The project's directory, where the host names it (src/analyze.ts).
                        let functions = request["project"].as_str().map(|dir| engine_functions(std::path::Path::new(dir))).unwrap_or_default();
                        self.connections.insert(self.next, Connection { file, answers: crate::lasting(), functions });
                        json!({ "status": "opened", "conn": self.next, "version": crate::engines::sqlite::sqlite_tree::version() })
                    }
                    // A file that cannot be opened is a database that cannot be reached: a build runs on `reylo/.cache/`.
                    Err(e) => json!({ "status": "unreachable", "message": e.to_string() }),
                }
            }
            crate::Op::Run => match self.connections.get_mut(&id) {
                None => closed(id),
                Some(c) => answered(c.run(&[sql], crate::plans(request).then_some(Scope::WithKeys)).pop().expect("an analysis of the statement")),
            },
            crate::Op::Query => match self.connections.get(&id) {
                None => closed(id),
                Some(c) => match c.file.open() {
                    Err(e) => json!({ "status": "unreachable", "message": e.to_string() }),
                    Ok(db) => match answers::rows(&db, sql, request["params"].as_array().map(Vec::as_slice).unwrap_or_default()) {
                        Ok(rows) => json!({ "status": "rows", "rows": rows }),
                        Err(e) => json!({ "status": "error", "message": e.message }),
                    },
                },
            },
            // The schema's fingerprint and its stamp, as every host reads them ([`schema`]).
            crate::Op::Schema => match self.connections.get(&id) {
                None => closed(id),
                Some(c) => match c.file.open() {
                    Err(e) => json!({ "status": "unreachable", "message": e.to_string() }),
                    Ok(db) => match c.schema(&db) {
                        Ok(schema) => schema.answer(),
                        Err(e) => json!({ "status": "error", "message": e.to_string() }),
                    },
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
                self.connections.remove(&id);
                json!({ "status": "ok" })
            }
            // Postgres's alone.
            crate::Op::Describe => return None,
        })
    }
}

/// A `run`'s answer: the analysis, with a note for each table its plan reads whole, for the type
/// check's hover; or why there is none.
fn answered(result: Result<(Analysis, Option<Report>), Failure>) -> Value {
    match result {
        Ok((mut analysis, planned)) => {
            if let Some(planned) = planned {
                planned.note(&mut analysis, "SQLite");
            }
            json!({ "status": "analysis", "analysis": analysis })
        }
        Err(Failure::Unreachable(message)) => json!({ "status": "unreachable", "message": message }),
        Err(failure) => json!({ "status": "error", "message": failure.to_string() }),
    }
}

fn closed(id: u64) -> Value {
    json!({ "status": "unreachable", "message": format!("connection {id} is closed") })
}

/// A database file for reading, as an analysis reads it: read-only, and through a copy of the file and its logs while another process holds it. The copy lasts as long as this does.
pub struct ReadableFile(File);

impl ReadableFile {
    /// The file `target` names: its path, or a SQLite URI with options ([`reylo_engine_core::url::sqlite_target`]).
    pub fn new(target: &str) -> ReadableFile {
        ReadableFile(File::new(target))
    }

    pub fn open(&self) -> rusqlite::Result<rusqlite::Connection> {
        self.0.open()
    }

    /// How the file stands at `now`, the time it is asked: while it stands so, no commit has
    /// changed its schema and no other file is in its place, so SQLite need not parse the schema
    /// again. None where that can't be told: another connection holds the file locked, or a file
    /// put in its place with its size, modification time and count would pass for it, as one can
    /// where the system keeps no change time (Windows) and while the file's own is as recent as the
    /// clock it is read from is coarse. SQLite is asked over a connection of its own, closed at
    /// once, since a commit in WAL mode is one by the log's index, which no file's times tell.
    /// Internal to `reylo-build`.
    #[doc(hidden)]
    #[cfg(not(target_family = "wasm"))]
    pub fn stands(&self, now: std::time::SystemTime) -> Option<Stands> {
        let now = now.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
        // More than two seconds, the coarsest a file system keeps.
        let file = self.0.leads().filter(|(_, stood)| stood.is_some_and(|(_, _, changed)| changed.is_some_and(|((seconds, _), _)| now - seconds > 2)))?;
        let db = self.0.connect().ok()?;
        db.busy_timeout(std::time::Duration::ZERO).ok()?;
        // Read from the file's header, which leaves the schema unparsed.
        let version = db.query_row(crate::engines::sqlite::schema_fingerprint::STAMP_QUERY, [], |row| row.get(0)).ok()?;
        Some(Stands { file, version })
    }
}

/// How a database file stood ([`ReadableFile::stands`]).
#[doc(hidden)]
#[cfg(not(target_family = "wasm"))]
#[derive(PartialEq, Eq)]
pub struct Stands {
    /// Where the path led and how the file there stood, since a file put in its place may count as many changes.
    file: (std::path::PathBuf, Stood),
    /// SQLite's count of the changes to the file's schema.
    version: i64,
}

impl File {
    fn new(target: &str) -> File {
        // A URI is one `sqlite_target` wrote, of an absolute path.
        let uri = target.get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:")).then(|| target.to_string());
        #[cfg(not(target_family = "wasm"))]
        let immutable = uri.as_deref().is_some_and(|uri| reylo_engine_core::url::query(uri).split('&').map(|option| option.split('=').next().unwrap_or_default()).any(|name| name == "immutable" || name.contains('%')));
        File {
            path: uri.as_deref().and_then(|uri| reylo_engine_core::url::sqlite_path(uri, std::path::Path::new("/")).ok()).unwrap_or_else(|| target.to_string()),
            uri,
            #[cfg(not(target_family = "wasm"))]
            immutable,
            #[cfg(not(target_family = "wasm"))]
            held: std::cell::Cell::new(false),
            #[cfg(not(target_family = "wasm"))]
            copies: std::cell::RefCell::new(None),
            #[cfg(not(target_family = "wasm"))]
            led: std::cell::RefCell::new(None),
        }
    }

    /// A new connection to the file itself, read-only, over which nothing was read yet.
    fn connect(&self) -> rusqlite::Result<Db> {
        Db::open_with_flags(self.uri.as_deref().unwrap_or(&self.path), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI)
    }

    /// Where the path leads, its links resolved, and how the file there stands ([`stood`]).
    #[cfg(not(target_family = "wasm"))]
    fn leads(&self) -> Option<(std::path::PathBuf, Stood)> {
        let led = std::fs::canonicalize(&self.path).ok()?;
        let stood = stood(&led);
        Some((led, stood))
    }

    /// The database, read-only; `:memory:` is an empty one.
    fn open(&self) -> rusqlite::Result<Db> {
        self.reopen(None)
    }

    /// [`File::open`], given `kept`, the connection it gave the statement before, which it gives
    /// again after the checks it makes of a new one: so the next statement of a window
    /// ([`Connection::run`]) meets a schema changed, a lock taken or Turso's rows written since as a
    /// request alone would, and the schema is parsed again only where it changed. A connection to a
    /// file opened `immutable`, which reads no change, to one since renamed, deleted, replaced or
    /// written ([`File::unchanged`]), or to a held file's copy made again since, gives way to a new one; and so
    /// does any on WebAssembly, where a connection lives for one request (below).
    fn reopen(&self, kept: Option<Db>) -> rusqlite::Result<Db> {
        if self.path == ":memory:" {
            return Db::open_in_memory();
        }
        #[cfg(target_family = "wasm")]
        let kept: Option<Db> = {
            drop(kept);
            None
        };
        // A held file's connection reads its copy, which `open_copy` keeps while it stands.
        #[cfg(not(target_family = "wasm"))]
        let (kept, copy) = if self.held.get() { (None, kept) } else { (kept.filter(|db| !self.immutable && self.unchanged(db)), None) };
        let db = match kept {
            Some(db) => db,
            None => {
                // Read before the open, so that a link pointed elsewhere meanwhile costs an open and no more.
                #[cfg(not(target_family = "wasm"))]
                self.led.replace(self.leads());
                self.connect()?
            }
        };
        // A database in WAL mode keeps its index in shared memory, the `-shm` file mapped, which
        // WebAssembly cannot map: in exclusive locking mode SQLite keeps the index in its own memory
        // and reads the log whole. WASI's file locks are no-ops, so the mode holds nothing against the
        // app's own connections; a native build keeps SQLite's usual locking, which would. The mode also
        // trusts that nothing else writes the file, so the connection lives for one request.
        #[cfg(target_family = "wasm")]
        {
            db.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
            tolerate_turso(&db)?;
        }
        // Natively the locks are real, and an engine that keeps the file locked for as long as its
        // connection is open (Turso's) leaves a reader waiting forever: after a short wait the program
        // reads a copy of the file and its write-ahead log, as they stand, which sees every committed
        // row and table; once a file is held, the next request goes to the copy without waiting.
        #[cfg(not(target_family = "wasm"))]
        {
            db.busy_timeout(std::time::Duration::from_millis(if self.held.get() { 0 } else { 250 }))?;
            match db.query_row("select count(*) from sqlite_schema", [], |_| Ok(())) {
                Err(rusqlite::Error::SqliteFailure(e, _)) if matches!(e.code, rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                    self.held.set(true);
                    return self.open_copy(copy);
                }
                Err(e) if turso_schema(&e) => {
                    allow_unreadable_rows(&db)?;
                    self.held.set(false);
                }
                Err(e) => return Err(e),
                Ok(()) => {
                    // One kept that reads past Turso's rows checks again that it reads past no other.
                    if db.db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_WRITABLE_SCHEMA)? {
                        allow_unreadable_rows(&db)?;
                    }
                    self.held.set(false);
                }
            }
        }
        Ok(db)
    }

    /// A copy of the database and its logs, opened, as they stand: made again only once the file or
    /// a log has changed since the last copy. Each log, the write-ahead log or the rollback journal,
    /// is copied after the file, and both again when the log's header changed meanwhile: a log
    /// restarted between the two copies would pair the file as it was with a log that no longer
    /// holds what the file lacks, while a checkpoint that only writes the file leaves the log
    /// holding every page it wrote. SQLite rolls a hot journal back when it opens the copy, which so
    /// reads the last commit of a file a writer was changing. `kept`, the copy's connection the
    /// statement before read, is given again while the copy stands.
    #[cfg(not(target_family = "wasm"))]
    fn open_copy(&self, kept: Option<Db>) -> rusqlite::Result<Db> {
        let failed = |e: std::io::Error| rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN), Some(format!("cannot copy the database the app holds: {e}")));
        let open = |copy: &std::path::Path| {
            let db = Db::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
            tolerate_turso(&db)?;
            Ok(db)
        };
        let mut copies = self.copies.borrow_mut();
        if copies.is_none() {
            *copies = Some(Copies::create().map_err(failed)?);
        }
        let copies = copies.as_mut().unwrap();
        let copy = copies.dir.join("db");
        let logs: Vec<(std::path::PathBuf, std::path::PathBuf)> = ["-wal", "-journal"].iter().map(|suffix| (format!("{}{suffix}", self.path).into(), copies.dir.join(format!("db{suffix}")))).collect();
        // The file and its logs as they stand: their sizes and times, which a write changes.
        let now = std::time::SystemTime::now();
        let stamp: Stamp = std::iter::once(std::path::Path::new(&self.path)).chain(logs.iter().map(|(from, _)| from.as_path())).map(stood).collect();
        if copies.made.as_ref() == Some(&stamp) {
            return kept.map_or_else(|| open(&copy), Ok);
        }
        // The copy is made again over the file it reads.
        drop(kept);
        for _ in 0..5 {
            for stale in logs.iter().map(|(_, to)| to.clone()).chain([copies.dir.join("db-shm")]) {
                let _ = std::fs::remove_file(stale);
            }
            let before: Vec<_> = logs.iter().map(|(from, _)| log_header(from)).collect();
            std::fs::copy(&self.path, &copy).map_err(failed)?;
            let mut changed = false;
            for ((from, to), header) in logs.iter().zip(&before) {
                // A log removed since its header was read is a log that changed.
                match header.map(|_| std::fs::copy(from, to)) {
                    Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => changed = true,
                    Some(Err(e)) => return Err(failed(e)),
                    _ => {}
                }
            }
            if !changed && logs.iter().zip(&before).all(|((from, to), header)| *header == log_header(to) && *header == log_header(from)) {
                // A file written within the last second may be written again in the same clock tick
                // with the same size, which the stamp would not tell from this copy, so the copy is
                // kept for the next request only once every time is older than that: git's rule for
                // a racy index entry.
                let settled = stamp.iter().flatten().all(|(_, modified, _)| modified.is_some_and(|m| now.duration_since(m).is_ok_and(|age| age >= std::time::Duration::from_secs(1))));
                copies.made = settled.then_some(stamp);
                return open(&copy);
            }
        }
        Err(failed(std::io::Error::other("its logs were restarted under every copy")))
    }

    /// Whether the path still leads to the file `db`, its last connection to the file itself, reads,
    /// as a new connection would read it: where it led as `db` opened it, its links resolved (a link
    /// pointed at another file since leads elsewhere); there to the same file, by its inode (one
    /// renamed or deleted since, or put in its place, is another; Windows refuses to move a file a
    /// connection holds open); and that file unwritten since, by its size and times ([`stood`]), where
    /// they were known. SQLite tells a change by the count of changes in the file's header, which a
    /// file copied over it in place can keep as it was, so a connection to a file written since
    /// gives way to a new one: a write SQLite does see costs a new connection and no more. A file
    /// system that keeps times to the second can't tell a copy made in the second the connection
    /// opened, nor can Windows, which keeps no change time, one whose modification time is set back.
    #[cfg(not(target_family = "wasm"))]
    fn unchanged(&self, db: &Db) -> bool {
        let led = std::fs::canonicalize(&self.path).is_ok_and(|now| self.led.borrow().as_ref().is_some_and(|(led, then)| *led == now && then.is_some_and(|(_, modified, _)| modified.is_some()) && *then == stood(&now)));
        #[cfg(unix)]
        {
            let mut moved = 0;
            led && db.file_control(rusqlite::DEFAULT_NAME, rusqlite::FileControl::HasMoved(&mut moved)).is_ok() && moved == 0
        }
        #[cfg(not(unix))]
        {
            let _ = db;
            led
        }
    }
}

/// The functions the host lists for the SQLite engines the app of the project at or above
/// `project` runs on ([`project::sqlite_engines`](crate::project::sqlite_engines)), one each that
/// only that engine has: Turso's own engine's `uuid4_str`, and beside it libSQL's
/// `libsql_vector_idx`. They change what Turso's engine answers is typed as (`uuid4()`, `regexp`),
/// so an app that runs none lists nothing, and keeps the analyses it had. Each is a function the
/// engine already knows, so listing it changes nothing else.
fn engine_functions(project: &std::path::Path) -> Vec<Vec<Value>> {
    let env: HashMap<String, String> = std::env::vars_os().map(|(name, value)| (name.to_string_lossy().into_owned(), value.to_string_lossy().into_owned())).collect();
    let engines = crate::project::sqlite_engines(project, &env);
    if !engines.turso {
        return Vec::new();
    }
    let mut rows = vec![vec![json!("uuid4_str"), json!(0), json!("s")]];
    if engines.libsql {
        rows.push(vec![json!("libsql_vector_idx"), json!(-1), json!("s")]);
    }
    rows
}

/// Whether SQLite refused the file's schema over a row only Turso's own engine writes: an index of
/// an access method SQLite doesn't have, as `CREATE INDEX docs_fts ON docs USING fts (body)` and the
/// `USING backing_btree` index of the table that holds its data. A schema refused for anything else
/// (a row that is corrupt, a materialized view) is refused as it was.
pub fn turso_schema(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(_, Some(m)) if m.starts_with("malformed database schema (") && m.ends_with("near \"USING\": syntax error"))
}

/// The tables, views and indexes `sqlite_schema` lists that SQLite didn't read, as it skips a row it
/// can't parse once the schema is writable: each one's name and DDL. (A trigger has no list to hold
/// it to; one that didn't parse is reported by the replay, if a statement it fires on fails.)
const UNREAD_QUERY: &str = "select name, sql from sqlite_schema s where sql is not null and ((type in ('table', 'view') and name not in (select name from pragma_table_list where schema = 'main')) or (type = 'index' and not exists (select 1 from pragma_index_list(s.tbl_name) i where i.name = s.name)))";

/// Reads the schema past Turso's own rows: with the schema writable, SQLite keeps every row it can
/// parse, and the engine's catalog query still lists each row's DDL
/// ([`DDL_QUERY`](crate::engines::sqlite::sqlite::DDL_QUERY)), whose replay leaves such an index out.
/// Every other row it can't parse is refused as SQLite refuses it, so a schema broken some other way
/// stays refused. The connection never writes: the file is opened read-only, and a held file's copy
/// is only read.
fn allow_unreadable_rows(db: &Db) -> rusqlite::Result<()> {
    db.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_WRITABLE_SCHEMA, true)?;
    let mut stmt = db.prepare(UNREAD_QUERY)?;
    let unread = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    match unread.into_iter().find(|(_, sql)| !crate::engines::sqlite::sqlite_tree::method_index(sql)) {
        Some((name, _)) => Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT), Some(format!("malformed database schema ({name})")))),
        None => Ok(()),
    }
}

/// Reads `db`'s schema, past Turso's own rows where SQLite refuses it over them ([`turso_schema`]).
/// Any other failure is left for the first statement to meet.
fn tolerate_turso(db: &Db) -> rusqlite::Result<()> {
    match db.query_row("select count(*) from sqlite_schema", [], |_| Ok(())) {
        Err(e) if turso_schema(&e) => allow_unreadable_rows(db),
        _ => Ok(()),
    }
}

/// A database file and its logs as they stood ([`stood`]).
#[cfg(not(target_family = "wasm"))]
type Stamp = Vec<Stood>;

/// A file as it stood, where it exists: its size, its modification time, and on Unix its change
/// time, which a write moves too and nothing but the system clock sets back, and which file it is,
/// by its device and inode, since another whose directory took its own's place keeps its own times.
#[cfg(not(target_family = "wasm"))]
type Stood = Option<(u64, Option<std::time::SystemTime>, Option<((i64, i64), (u64, u64))>)>;

/// How the file at `path` stands now.
#[cfg(not(target_family = "wasm"))]
fn stood(path: &std::path::Path) -> Stood {
    std::fs::metadata(path).ok().map(|m| {
        #[cfg(unix)]
        let changed = {
            use std::os::unix::fs::MetadataExt;
            Some(((m.ctime(), m.ctime_nsec()), (m.dev(), m.ino())))
        };
        #[cfg(not(unix))]
        let changed = None;
        (m.len(), m.modified().ok(), changed)
    })
}

/// The first 32 bytes of a log, its header: a restarted write-ahead log has another checkpoint
/// sequence number and salts, and a rollback journal another nonce. None where there is no log, or
/// none yet.
#[cfg(not(target_family = "wasm"))]
fn log_header(path: &std::path::Path) -> Option<[u8; 32]> {
    let mut header = [0; 32];
    std::io::Read::read_exact(&mut std::fs::File::open(path).ok()?, &mut header).ok()?;
    Some(header)
}

/// A directory of the program's own for the copies of a held file, removed with its connection:
/// made where nothing was, so that no directory or link another user put in the shared temporary
/// directory is written through, and on Unix open to its own user alone.
#[cfg(not(target_family = "wasm"))]
struct Copies {
    dir: std::path::PathBuf,
    /// The file and its logs as they stood when the copy in `dir` was made: while they stand so, the
    /// copy is read again.
    made: Option<Stamp>,
}

#[cfg(not(target_family = "wasm"))]
impl Copies {
    fn create() -> std::io::Result<Copies> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        let mut tries = 0;
        loop {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
            let dir = std::env::temp_dir().join(format!("reylo-sqlite-{}-{}-{nanos:08x}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            // `create` refuses a path that exists, where `create_dir_all` would take it.
            match builder.create(&dir) {
                Ok(()) => return Ok(Copies { dir, made: None }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 16 => tries += 1,
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for Copies {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    /// The tests that hold a file take turns: the bundled SQLite's page cache is one pool for the
    /// process, so a connection of another test lends this one's cache room, and a transaction
    /// meant to spill its pages into the file spills none.
    static TURNS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_schema_is_read_past_turso_s_own_index_rows_and_no_other_row_sqlite_cannot_parse() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-turso-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The rows Turso's own engine writes for a full-text index, and `more` after them.
        let file = |name: &str, more: &[&str]| {
            let path = dir.join(format!("{name}.db"));
            let _ = std::fs::remove_file(&path);
            let db = Db::open(&path).unwrap();
            db.execute_batch("create table docs (id integer primary key, body text not null)").unwrap();
            db.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_WRITABLE_SCHEMA, true).unwrap();
            for sql in ["CREATE INDEX docs_fts ON docs USING fts (body)"].iter().chain(more) {
                db.execute("insert into sqlite_schema values ('index', ?1, 'docs', 0, ?2)", [sql.split_whitespace().nth(2).unwrap(), sql]).unwrap();
            }
            path.to_str().unwrap().to_string()
        };
        let analysis = Session::open(&file("fts", &[]), &dir).unwrap().analyze("select id, body from docs").unwrap();
        assert!(analysis.diagnostics.is_empty(), "{:?}", analysis.diagnostics);
        // A row SQLite can't parse for any other reason is still a schema it refuses.
        let Err(e) = Session::open(&file("broken", &["CREATE INDEX docs_broken ON docs (body"]), &dir) else { panic!("a broken index read") };
        assert!(e.to_string().contains("malformed database schema (docs_broken)"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_insert_into_a_table_declaring_on_conflict_replace_reaches_what_its_delete_cascades_to() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-replace-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reached = |name: &str, clause: &str| {
            let path = dir.join(format!("{name}.db"));
            let _ = std::fs::remove_file(&path);
            Db::open(&path).unwrap().execute_batch(&format!("create table p (id integer primary key, email text {clause}); create table c (id integer primary key, pid integer not null references p (id) on delete cascade);")).unwrap();
            let analysis = Session::open(path.to_str().unwrap(), &std::env::temp_dir()).unwrap().analyze("insert into p (email) values (:e)").unwrap();
            let Some(reylo_engine_core::types::Capabilities { tables: reylo_engine_core::types::CapabilityTables::Named(tables), .. }) = analysis.capabilities else { panic!("{clause}: {:?}", analysis.capabilities) };
            // The errors it may raise name the tables it reaches too: `c`'s NOT NULL.
            let errors = serde_json::to_value(&analysis.errors).unwrap();
            let named = errors["SQLITE_CONSTRAINT_NOTNULL"]["table"].as_array().is_some_and(|t| t.contains(&serde_json::json!("c")));
            (tables.into_keys().collect::<Vec<_>>(), named)
        };
        // The UNIQUE's REPLACE deletes the row the insert conflicts with, and its children with it,
        // however the DDL spells the clause.
        for (name, clause) in [("plain", "unique on conflict replace"), ("lines", "unique on conflict\n  replace"), ("case", "UNIQUE On Conflict RePlace"), ("comment", "unique on /* the old row goes */ conflict -- and is deleted\n replace")] {
            assert_eq!(reached(name, clause), (vec!["c".to_string(), "p".to_string()], true), "{clause}");
        }
        // A UNIQUE that aborts deletes nothing.
        assert_eq!(reached("abort", "unique"), (vec!["p".to_string()], false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn check_scans(db: &Db, sql: &str, expected: &[&str]) {
        for scope in [Scope::Statement, Scope::WithKeys] {
            let scans = sqlite_scans(db, sql, scope, None).unwrap();
            assert_eq!(scans.iter().map(|f| f.scan.table.as_str()).collect::<Vec<_>>(), expected, "{sql}");
        }
    }

    fn check_analyzed_scans(db: &Db, sql: &str, expected: &[&str]) {
        let analysis = answers::analyze_with(db, sql, &mut AnswerCache::until_cleared(), &[]).unwrap();
        assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
        for scope in [Scope::Statement, Scope::WithKeys] {
            let report = plan(db, &analysis, scope);
            assert_eq!(report.unchecked, None, "{sql}");
            assert_eq!(report.scans.iter().map(|f| f.scan.table.as_str()).collect::<Vec<_>>(), expected, "{sql}");
        }
    }

    #[test]
    fn a_sqlite_write_uses_the_targets_cast_even_when_a_trigger_opens_another_table() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (pid text, name text) strict;
             create table audit_log (pid text, name text) strict;
             create index converted on events (cast(pid as text));
             insert into events values ('a', 'one'), ('a', 'two'), ('a', 'three');
             analyze",
        )
        .unwrap();
        let check = |sql: &str, expected: &[&str]| check_analyzed_scans(&db, sql, expected);
        let update = "update events set name = 'b' where cast(pid as text) = 'a'";
        check(update, &[]);
        db.execute_batch(
            "create trigger audit_update after update on events begin insert into audit_log values (new.pid, new.name); end;
             create trigger audit_delete after delete on events begin insert into audit_log values (old.pid, old.name); end;",
        )
        .unwrap();
        check(update, &[]);
        check("update events as e not indexed set name = 'b' where cast(e.pid as text) = 'a'", &[]);
        check("update events set name = (select max(name) from audit_log) where cast(pid as text) = 'a'", &[]);
        check("delete from events where cast(pid as text) = 'a'", &[]);
        check("update events set name = 'b' where cast(pid as TEXT) = 'a'", &["events"]);
        check("delete from events where cast(pid as text) collate nocase = 'a'", &["events"]);
        check("update events set name = (select max(name) from audit_log where cast(pid as text) = 'a') where cast(pid as text) = 'a'", &["audit_log"]);
    }

    #[test]
    fn a_sqlite_view_write_checks_the_table_the_statement_reads_not_the_trigger_writes() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (id integer primary key, pid text, name text) strict;
             create index converted on events (cast(pid as text));
             insert into events (pid) values ('a'), ('a'), ('a');
             create view editable as select id, pid, name from events;
             create trigger remove instead of delete on editable begin delete from events where id = old.id; end;
             create trigger change instead of update on editable begin update events set name = new.name where id = old.id; end;
             analyze",
        )
        .unwrap();
        for audited in [false, true] {
            if audited {
                db.execute_batch(
                    "create table audit_log (pid text) strict;
                     create index logged on audit_log (cast(pid as TEXT));
                     create trigger audit_update after update on events begin insert into audit_log values (new.pid); end;
                     create trigger audit_delete after delete on events begin insert into audit_log values (old.pid); end;",
                )
                .unwrap();
            }
            for write in ["delete from editable", "update editable set name = 'b'"] {
                check_analyzed_scans(&db, &format!("{write} where cast(pid as text) = 'a'"), &[]);
                check_analyzed_scans(&db, &format!("{write} where cast(pid as TEXT) = 'a'"), &["events"]);
            }
        }
    }

    #[test]
    fn a_sqlite_index_serves_the_comparison_only_under_its_collation() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (id integer primary key, pid text, name text) strict;
             create index folded on events (pid collate nocase);
             create index named on events (name);
             create table parents (id text primary key) strict;
             create table tags (tag text collate nocase primary key) without rowid;
             create trigger added after insert on parents begin
                 update events set name = 'new' where pid = new.id;
             end;",
        )
        .unwrap();
        let check = |sql: &str, expected: &[&str]| check_scans(&db, sql, expected);
        // A table scan, a covering index scan and a trigger's own program.
        check("select name from events where pid = ?1", &["events"]);
        check("select id from events where pid >= ?1", &["events"]);
        check("insert into parents values (?1)", &["events"]);
        check("select name from events where pid collate nocase = ?1", &[]);
        check("select id from parents where id collate nocase = ?1", &["parents"]);
        check("select tag from tags where tag collate binary = ?1", &["tags"]);
        // A rowid lookup serves its own arm, whether read from the table or
        // a covering index. A comparison within the row isn't a lookup.
        check("select * from events where id = 1 or pid = 'a'", &["events"]);
        check("select id from events indexed by folded where pid = ?1 or id = ?2", &["events"]);
        check("select * from events where rowid > 4000000000 or pid = ?1", &["events"]);
        check("select * from events where id <> 1 or pid = ?1", &[]);
        check("select * from events where id = pid or pid = ?1", &[]);
        check("select * from events where pid = ?1 or id = pid + 1", &[]);
        check("select * from events where id = 1 or pid collate nocase = ?1", &[]);
        // Casting the key prevents a lookup by the plain index. Casting the lookup value doesn't.
        check("select name from events where cast(id as text) = '1' and pid = 'a'", &["events"]);
        check("select id from events indexed by folded where pid = ?1 and cast(id as text) = ?2", &["events"]);
        check("select * from events where id = cast(?1 as integer) or pid = ?2", &["events"]);
        check("select * from events where cast(id as text) = ?1 or pid = ?2", &[]);
        check("select * from events where cast(name as text) = ?1 and pid = ?2", &["events"]);
        // The sum can overwrite the register that held the first arm's rowid.
        check("select * from events where id = 1 or (id + 1 = 2 and pid = 'a')", &["events"]);
        // Force the loop even with a usable index, so every term is checked
        // against the catalog, not just the plan SQLite chose.
        check("select * from events not indexed where pid is null", &[]);
        check("select * from events not indexed where pid = ?1 and name = ?2", &[]);
        check("select * from events not indexed where pid = ?1 or name = ?2", &["events"]);
        check("select * from events not indexed where pid collate nocase = ?1 or name = ?2", &[]);
        check("select * from events not indexed where pid collate nocase = ?1 or pid = ?2", &["events"]);
        // A low-selectivity index can be passed up even without NOT INDEXED.
        db.execute_batch("insert into events (pid, name) values ('a', 'open'), ('a', 'open'), ('a', 'open'); analyze").unwrap();
        check("select name from events where pid collate nocase = ?1", &[]);
        check("select name from events where pid = ?1", &["events"]);
        // Either arm can use named, even with an unindexed conjunct.
        check("select * from events where name = 'open' or (name = 'closed' and pid = 'b')", &[]);
        check("select * from events where (name = 'closed' and pid = 'b') or name = 'open'", &[]);
        check("select * from events where (pid = 'b' and name = 'closed') or (name = 'open' and pid > 'a')", &[]);
        // An arm with no matching index still needs one, in either order.
        check("select * from events where pid = 'a' or (name = 'closed' and pid = 'b')", &["events"]);
        check("select * from events where (name = 'closed' and pid = 'b') or pid = 'a'", &["events"]);
        check("select * from events where (name = 'open' and pid = 'b') or pid collate nocase = 'a'", &[]);
        check("select * from events where (name = 'open' or pid = 'b') and pid collate nocase = 'a'", &[]);
        db.execute_batch("create index exact on events (pid)").unwrap();
        check("select name from events not indexed where cast(id as text) = '1' and pid = 'a'", &[]);
        check("select name from events where cast(pid as text) = 'a'", &["events"]);
        check("select * from events not indexed where id = 1 or pid = 'a'", &[]);
        check("select * from events not indexed where pid = ?1", &[]);
        check("select * from events not indexed where pid collate nocase = ?1", &[]);
        db.execute_batch("drop index folded").unwrap();
        check("select * from events where pid collate nocase = ?1", &["events"]);
    }

    #[test]
    fn a_sqlite_cast_can_use_a_matching_index_even_after_analyze() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (id integer primary key, pid text, name text) strict;
             create index exact on events (pid);
             insert into events (pid, name) values ('a', 'open'), ('a', 'open'), ('a', 'open');",
        )
        .unwrap();
        let check = |sql: &str, expected: &[&str]| check_scans(&db, sql, expected);
        check("select name from events where cast(pid as text) = 'a'", &["events"]);
        db.execute_batch("create index converted on events (cast(pid as text))").unwrap();
        check("select name from events where cast(pid as text) = 'a'", &[]);
        db.execute_batch("analyze").unwrap();
        check("select name from events where cast(pid as text) = 'a'", &[]);
        // Neither the projection nor the sort supplies the filter's cast.
        check("select name, cast(pid as integer) from events where cast(pid as text) = ?1", &[]);
        check("select name, cast(pid as integer) from events where cast(pid as text) = 'a'", &[]);
        check("select name, cast(pid as text) from events where cast(pid as integer) = ?1", &["events"]);
        check("select name, cast(pid as integer) from events not indexed where cast(pid as text) = ?1", &[]);
        check("select name, cast(pid as text) from events not indexed where cast(pid as integer) = ?1", &["events"]);
        check("select name, cast(pid as text) from events where cast(pid as TEXT) = ?1", &["events"]);
        check("select name, cast(pid as TEXT) from events where cast(pid as text) = ?1", &[]);
        check("select name, cast(pid as text) from events where cast(pid as varchar) = ?1", &["events"]);
        check("select name from events where (cast(pid as text) = ?1) order by cast(pid as TEXT)", &[]);
        // In a predicate, the Cast instruction tells text from integer but not text from TEXT.
        check("select name from events not indexed where cast(pid as text) = 'a' and cast(pid as integer) = 0", &[]);
        check("select name from events not indexed where cast(pid as text) = 'a' or cast(pid as integer) = 0", &["events"]);
        check("select name from events not indexed where cast(pid as text) = 'a' or cast(pid as TEXT) = 'b'", &["events"]);
        check("select name from events not indexed where cast(events.\"PID\" as text) = ?1", &[]);
        check("select name from events not indexed where cast(pid as text) = cast(?1 as text)", &[]);
        check("select name from events not indexed where cast(cast(pid as text) as integer) = 1", &["events"]);
        check("select name from events where cast(pid as text) collate nocase = ?1", &["events"]);
        // SQLite compares the type name byte for byte, even at the same affinity.
        check("select name from events where cast(pid as TEXT) = 'a'", &["events"]);
        check("select name from events where cast(pid as varchar) = 'a'", &["events"]);
        check("select name from events where cast(name as text) = 'open'", &["events"]);
        check("select name from events where lower(pid) = 'a'", &["events"]);
        db.execute_batch(
            "drop index converted;
             create index suffix on events (cast(pid as text) || '');
             create index second on events (name, cast(pid as text));
             create index some on events (cast(pid as text)) where name = 'open';
             analyze",
        )
        .unwrap();
        check("select name from events where cast(pid as text) = 'a'", &["events"]);
        check("select name, cast(pid as integer) from events indexed by second where cast(pid as text) = ?1", &["events"]);
        db.execute_batch("create index folded on events ((cast(pid as text) collate nocase) desc, name); analyze").unwrap();
        check("select * from events not indexed where cast(pid as text) collate nocase = ?1", &[]);
        check("select name from events where cast(pid as text) = 'a'", &["events"]);
        db.execute_batch("create index sized on events ((cast((pid) as varchar(16))) desc)").unwrap();
        check("select name from events not indexed where cast(pid as varchar(16)) = 'a'", &[]);
        check("select name from events not indexed where cast(pid as varchar(17)) = 'a'", &["events"]);
        db.execute_batch("drop index exact").unwrap();
        check("select name from events not indexed where cast(id as text) = '1' and pid = 'a'", &["events"]);
        db.execute_batch("create index by_id on events (cast(id as text))").unwrap();
        check("select name from events not indexed where cast(id as text) = '1' and pid = 'a'", &[]);
        check("select cast(id as integer) from events not indexed where cast(id as text) = '1' and pid = 'a'", &[]);
        check("select cast(id as text) from events not indexed where cast(id as integer) = 1 and pid = 'a'", &["events"]);
    }

    #[test]
    fn a_sqlite_filter_can_read_a_cast_by_its_alias() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (pid text, name text) strict;
             insert into events values ('a', 'open'), ('a', 'open'), ('a', 'open');
             create index converted on events (cast(pid as text));
             analyze",
        )
        .unwrap();
        let check = |sql: &str, expected: &[&str]| check_scans(&db, sql, expected);
        check("select name from (select name, cast(pid as text) as k from events) where k = 'a'", &[]);
        check("select name, cast(pid as text) k from events not indexed where k = ?1", &[]);
        check("with v as (select name, cast(pid as text) as [Key] from events not indexed) select name from v where v.key = ?1", &[]);
        // Two casts with the same affinity. Only the one the filter reads counts.
        let source = "(select name, cast(pid as text) as k, cast(pid as TEXT) as printed from events not indexed)";
        check(&format!("select name from {source} where k = :printed"), &[]);
        check(&format!("select name from {source} where printed = 'a'"), &["events"]);
        check(&format!("select name from {source} where k collate nocase = 'a'"), &["events"]);
    }

    #[test]
    fn a_sqlite_input_column_takes_precedence_over_a_cast_alias() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (pid text, name text) strict;
             insert into events values ('a', 'open'), ('a', 'open'), ('a', 'open');
             create index converted on events (cast(pid as text));
             analyze",
        )
        .unwrap();
        for (column, alias) in [("events.pid", "pid"), ("pid", "PID"), ("name", "name")] {
            let sql = format!("select cast(pid as varchar) as {alias} from events where {column} is not null and cast(pid as text) = 'a'");
            check_scans(&db, &sql, &[]);
        }
        check_scans(&db, "select cast(pid as varchar) as pid from events where cast(pid as text) = 'a' and exists (select 1 from events e where e.pid is not null)", &[]);
        // A subquery's result, by contrast, is an input to the outer query.
        check_scans(&db, "select name from (select name, cast(pid as text) as pid from events not indexed) as q where q.pid = 'a'", &[]);
        check_scans(&db, "with q as (select name, cast(pid as text) as pid from events not indexed) select name from q where pid = 'a'", &[]);
        check_scans(&db, "with q as (select name, cast(pid as text) as pid from events not indexed), r as (select name from q where q.pid = 'a') select name from r", &[]);
        check_scans(&db, "select cast(pid as varchar) as k from events where k = 'a' or cast(pid as text) = 'b'", &["events"]);
    }

    #[test]
    fn only_a_sqlite_selects_own_inputs_shadow_its_cast_alias() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (pid text, name text) strict;
             create table tags (k text, pid text) strict;
             insert into events values ('a', 'open'), ('a', 'open'), ('a', 'open');
             create index converted on events (cast(pid as text));
             analyze",
        )
        .unwrap();
        // The same name in a different SELECT doesn't hide the alias.
        let sql = "select cast(pid as varchar) as k, (select count(*) from tags) as n from events where k = 'a' or cast(pid as text) = 'b'";
        check_scans(&db, sql, &["events"]);
        check_scans(&db, "select cast(pid as text) as k, (select count(*) from tags) as n from events not indexed where k = 'a'", &[]);
        check_scans(&db, "select cast(pid as varchar) as k from events where exists (select 1 from tags) and (k = 'a' or cast(pid as text) = 'b')", &["events"]);
        check_scans(&db, "select (select cast(pid as varchar) as name from tags) as n from events where name is not null and cast(pid as text) = 'a'", &[]);
        // In the same SELECT, k is the joined table's column, not the cast.
        for from in ["events e cross join tags", "events e, main.[tags] t", "tags join events e on k is not null"] {
            check_scans(&db, &format!("select cast(e.pid as varchar) as k from {from} where k is not null and cast(e.pid as text) = 'a'"), &[]);
        }
        db.execute_batch("alter table tags rename column k to other").unwrap();
        check_scans(&db, sql, &["events"]);
    }

    #[test]
    fn sqlite_compound_arms_use_their_own_casts_and_the_first_arms_output_names() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (pid text, name text) strict;
             create table archive (pid text, name text) strict;
             create index event_cast on events (cast(pid as text) collate nocase);
             create index archive_cast on archive (cast(pid as text) collate nocase);",
        )
        .unwrap();
        for expected in [&["events"][..], &[][..]] {
            for hint in ["", " not indexed"] {
                for alias in [" as k", " as other", ""] {
                    for (left, right) in [("events", "archive"), ("archive", "events")] {
                        let arm = |table: &str, label: &str| {
                            let pid = if table == "events" { "pid collate nocase" } else { "pid" };
                            format!("select name, cast({pid} as text){label} from {table}{hint}")
                        };
                        let body = format!("{} union all {}", arm(left, " as k"), arm(right, alias));
                        check_scans(&db, &format!("select name from ({body}) where k collate nocase = 'a'"), expected);
                        check_scans(&db, &format!("with q as ({body}) select name from q where q.k collate nocase = 'a'"), expected);
                        check_scans(&db, &format!("with q(label, code) as ({body}) select label from q where code collate nocase = 'a'"), expected);
                    }
                }
            }
            if !expected.is_empty() {
                db.execute_batch("create index inner_cast on events (cast(pid collate nocase as text) collate nocase)").unwrap();
            }
        }
        check_scans(
            &db,
            "select name from (select name, cast(pid collate nocase as text) as k from events not indexed
             union all select name, cast(pid as text) from events not indexed) where k collate nocase = 'a'",
            &[],
        );
    }

    #[test]
    fn a_stored_sqlite_cast_names_its_column_even_behind_a_view() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (pid text, name text) strict;
             create index second on events (name, cast(pid as text));
             create view labels as select name, cast(pid as text) as k from events indexed by second;",
        )
        .unwrap();
        for sql in [
            "select name from (select name, cast(pid as text) as k from events indexed by second) where k = 'a'",
            "select name from labels where k = 'a'",
        ] {
            for scope in [Scope::Statement, Scope::WithKeys] {
                let scans = sqlite_scans(&db, sql, scope, None).unwrap();
                assert_eq!(scans.len(), 1, "{sql}");
                assert_eq!(scans[0].scan.columns, ["pid"], "{sql}");
            }
            db.execute_batch("create index converted on events (cast(pid as text))").unwrap();
            check_scans(&db, sql, &[]);
            db.execute_batch("drop index converted").unwrap();
        }
    }

    #[test]
    fn a_collation_inside_a_sqlite_cast_is_part_of_the_index_expression() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table events (pid text, name text) strict;
             insert into events values ('a', 'open'), ('a', 'open'), ('a', 'open');
             create index folded on events (cast(pid as text) collate nocase);",
        )
        .unwrap();
        let projections = |expected: &[&str]| {
            check_scans(&db, "select name from events where cast(pid collate nocase as text) = 'a'", expected);
            check_scans(&db, "select cast(pid as text) from events where cast(pid collate nocase as text) = 'a'", expected);
        };
        projections(&["events"]);
        db.execute_batch("analyze").unwrap();
        projections(&["events"]);
        db.execute_batch("drop index folded; create index inside on events (cast(pid collate nocase as text) collate nocase); analyze").unwrap();
        projections(&[]);
        check_scans(&db, "select name from events not indexed where cast((pid collate NOCASE) as text) = ?1", &[]);
        check_scans(&db, "select name from events not indexed where cast(pid as text) collate nocase = ?1", &["events"]);
        check_scans(&db, "select name from events not indexed where cast(pid collate binary as text) collate nocase = ?1", &["events"]);
    }

    #[test]
    fn a_comparisons_collation_must_be_named_in_full() {
        assert_eq!(comparison_collation("BINARY-8"), Some("BINARY"));
        assert_eq!(comparison_collation("a-b-16LE"), Some("a-b"));
        assert_eq!(comparison_collation("NOCASE-16BE"), Some("NOCASE"));
        for p4 in ["", "-8", "NOCASE", "BINARY-?", "123456789012345678-8"] {
            assert_eq!(comparison_collation(p4), None);
        }
    }

    #[test]
    fn a_report_counts_each_set_of_filter_columns_once_but_a_host_sees_each_order() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch("create table events (kind text, source text, label text) strict").unwrap();
        let sql = "select * from events where kind = ?1 and source = ?2
                   union all select * from events where source = ?3 and kind = ?4
                   union all select * from events where kind = ?5 and label = ?6";
        let columns = |scope| sqlite_scans(&db, sql, scope, None).unwrap().into_iter().map(|f| f.scan.columns).collect::<Vec<_>>();
        assert_eq!(columns(Scope::Statement), [["kind", "source"], ["source", "kind"], ["kind", "label"]]);
        assert_eq!(columns(Scope::WithKeys), [["kind", "source"], ["kind", "label"]]);
    }

    #[test]
    fn the_tables_triggers_and_foreign_key_actions_read_whole_are_found_in_their_own_programs() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table orgs (id integer primary key, name text not null) strict;
             create table users (id integer primary key, org_id integer not null references orgs on delete cascade, email text not null) strict;
             create table invoices (id integer primary key, org_id integer references orgs on delete set null on update cascade, cents integer not null) strict;
             create table projects (id integer primary key, org_id integer not null references orgs on delete cascade) strict;
             create index projects_org on projects (org_id);
             create table audit (id integer primary key, org_name text not null, at text) strict;
             create table notes (id integer primary key, body text) strict;
             create view org_names as select id, name from orgs;
             create trigger orgs_renamed after update of name on orgs begin update audit set at = 'renamed' where org_name = old.name; end;
             create trigger orgs_created before insert on orgs begin delete from audit where org_name = new.name; end;
             create trigger org_names_renamed instead of update on org_names begin update orgs set name = new.name where id = old.id; end;
             create trigger users_gone after delete on users begin delete from notes where body = old.email; end;",
        )
        .unwrap();
        let read_on = |db: &Db, sql: &str| {
            let mut found: Vec<String> = sqlite_scans(db, sql, Scope::WithKeys, None).unwrap().iter().map(|s| format!("{}{}: {}", s.scan.table, s.foreign_key.as_ref().map_or(if s.scan.join { " (join)".to_string() } else { String::new() }, |to| format!(" (key to {to})")), s.scan.columns.join(", "))).collect();
            found.sort();
            found
        };
        let read = |sql: &str| read_on(&db, sql);
        // Each child's foreign key, which the delete checks in its own program and acts on (cascade,
        // set null) in programs of their own, and the trigger the cascade into users fires;
        // projects' is indexed. The statement finds orgs by its rowid.
        assert_eq!(read("delete from orgs where id = ?1"), ["invoices (key to orgs): org_id", "notes: body", "users (key to orgs): org_id"]);
        // A key that changes is checked in each child, by the old key and by the new, which is one
        // finding a child, and cascades into invoices.
        assert_eq!(read("update orgs set id = ?1 where id = ?2"), ["invoices (key to orgs): org_id", "users (key to orgs): org_id"]);
        // An `after` and a `before` trigger, and an `instead of` trigger on a view, whose update
        // fires the `after` trigger. An insert that writes more than one row (its trigger's, or a
        // second row) has a loop for the children a new key repairs, which never runs where
        // nothing in the statement breaks a key.
        assert_eq!(read("update orgs set name = ?1 where id = ?2"), ["audit: org_name"]);
        assert_eq!(read("insert into orgs (name) values (?1)"), ["audit: org_name"]);
        assert_eq!(read("insert into orgs (name) values (?1), (?2)"), ["audit: org_name"]);
        assert_eq!(read("update org_names set name = ?1 where id = ?2"), ["audit: org_name"]);
        assert_eq!(read("delete from users where id = ?1"), ["notes: body"]);
        // An index on each column serves every one of them.
        db.execute_batch("create index users_org on users (org_id); create index invoices_org on invoices (org_id); create index audit_name on audit (org_name); create index notes_body on notes (body);").unwrap();
        for sql in ["delete from orgs where id = ?1", "update orgs set id = ?1 where id = ?2", "update orgs set name = ?1 where id = ?2", "insert into orgs (name) values (?1)", "update org_names set name = ?1 where id = ?2", "delete from users where id = ?1"] {
            assert_eq!(read(sql), Vec::<String>::new(), "{sql}");
        }
        // A key of two text columns, a deferred one, one to its own table, a trigger of three
        // statements, which reads `old` and `new` into registers its earlier statements wrote, and
        // one of two joins.
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table teams (slug text primary key, region text not null, unique (slug, region)) strict;
             create table members (id integer primary key, slug text not null, region text not null, foreign key (slug, region) references teams (slug, region) on delete cascade) strict;
             create table tags (id integer primary key, team text references teams deferrable initially deferred) strict;
             create table a (id integer primary key, x text, y text) strict;
             create table b (id integer primary key, x text) strict;
             create table nodes (id integer primary key, parent_id integer references nodes) strict;
             create table people (id integer primary key, email text, phone text) strict;
             create table lookup (id integer primary key, by_email text, by_phone text, v text) strict;
             create table hits (id integer primary key, v text) strict;
             create table other (id integer primary key, handle text) strict;
             create trigger people_checked before insert on people begin insert into hits (v) select p.email from people p join (select distinct handle from other) o on o.handle = p.email where p.id > 0; end;
             create trigger people_added after insert on people begin insert into hits (v) select l.v from people p join lookup l on l.by_email = p.email; insert into hits (v) select l.v from people p join lookup l on l.by_phone = p.phone; end;
             create trigger teams_moved after update of region on teams begin update a set y = 'z' where x = old.slug; delete from b where x = old.region; delete from a where y = new.slug; end;",
        )
        .unwrap();
        // The delete's own check joins members to the team's row, and the cascade filters the
        // same rows by the key it is passed: one finding. The deferred key is checked too.
        assert_eq!(read_on(&db, "delete from teams where slug = ?1"), ["members (key to teams): slug, region", "tags (key to teams): team"]);
        // A new team ends a deferred violation a tag written before it left. A second row makes
        // the insert look for the members a new key repairs, which no row of it breaks.
        assert_eq!(read_on(&db, "insert into teams (slug, region) values (?1, ?2)"), ["tags (key to teams): team"]);
        assert_eq!(read_on(&db, "insert into teams (slug, region) values (?1, ?2), (?3, ?4)"), ["tags (key to teams): team"]);
        // A new region changes members' key, not tags', and the trigger filters by `old` and `new`.
        assert_eq!(read_on(&db, "update teams set region = ?1 where slug = ?2"), ["a: x", "a: y", "b: x", "members (key to teams): slug, region"]);
        // A row written before its parent, in one statement, breaks the key until the parent's row
        // comes, which looks for the children it repairs.
        assert_eq!(read_on(&db, "insert into nodes values (?1, ?2), (?3, ?4)"), ["nodes (key to nodes): parent_id"]);
        // A trigger's joins that SQLite builds an automatic index for, each on its own columns,
        // after another trigger's automatic index of a subquery's rows, which is no table's.
        assert_eq!(read_on(&db, "insert into people (email, phone) values (?1, ?2)"), ["lookup (join): by_email", "lookup (join): by_phone"]);
        // An index whose first column is the key's serves the key's check only where SQLite can
        // look the key up in it, by the referenced column's collation and affinity, which a
        // NOCASE index, a NOCASE parent and an integer parent of a text key each break; and it
        // serves it whatever the table's statistics, which make SQLite read kids whole here. A
        // column that refers to two tables is the key of the table the statement deletes from.
        let db = Db::open_in_memory().unwrap();
        db.execute_batch(
            "create table parents (id text primary key) strict;
             create table nocase_kids (id integer primary key, pid text references parents) strict;
             create index nocase_kids_pid on nocase_kids (pid collate nocase);
             create table kids (id integer primary key, pid text references parents) strict;
             create index kids_pid on kids (pid);
             insert into parents values ('a');
             with recursive n(i) as (select 1 union all select i + 1 from n where i < 5000) insert into kids (pid) select 'a' from n;
             analyze;
             create table folded (id text collate nocase primary key) strict;
             create table folded_kids (id integer primary key, fid text references folded) strict;
             create index folded_kids_fid on folded_kids (fid);
             create table numbered (id integer primary key) strict;
             create table numbered_kids (id integer primary key, nid text references numbered) strict;
             create index numbered_kids_nid on numbered_kids (nid);
             create table a (id text primary key) strict;
             create table b (id text primary key) strict;
             create table both_kids (id integer primary key, pid text references a references b) strict;
             create table Accounts (id text primary key) strict;
             create table logs (id integer primary key, accountId text references accounts (id)) strict;
             create index logs_folded on logs (accountId collate nocase);",
        )
        .unwrap();
        assert_eq!(read_on(&db, "delete from parents where id = ?1"), ["nocase_kids (key to parents): pid"]);
        assert_eq!(read_on(&db, "delete from folded where id = ?1"), ["folded_kids (key to folded): fid"]);
        assert_eq!(read_on(&db, "delete from numbered where id = ?1"), ["numbered_kids (key to numbered): nid"]);
        assert_eq!(read_on(&db, "delete from a where id = ?1"), ["both_kids (key to a): pid"]);
        assert_eq!(read_on(&db, "delete from b where id = ?1"), ["both_kids (key to b): pid"]);
        // A key that names its table in another case than the table's own is that table's.
        assert_eq!(read_on(&db, "delete from Accounts where id = ?1"), ["logs (key to Accounts): accountId"]);
        assert_eq!(read_on(&db, "update Accounts set id = ?1 where id = ?2"), ["logs (key to Accounts): accountId"]);
        db.execute_batch("create index nocase_kids_pid_binary on nocase_kids (pid); create index folded_kids_fid_nocase on folded_kids (fid collate nocase); create index both_kids_pid on both_kids (pid); create index logs_account on logs (accountId)").unwrap();
        for sql in ["delete from parents where id = ?1", "delete from folded where id = ?1", "delete from a where id = ?1", "delete from Accounts where id = ?1"] {
            assert_eq!(read_on(&db, sql), Vec::<String>::new(), "{sql}");
        }
    }

    #[test]
    fn a_urls_options_reach_sqlite_and_a_mode_that_writes_reads() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-options-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Db::open(dir.join("my app.db")).unwrap().execute_batch("create table users (id integer primary key); insert into users values (1);").unwrap();
        let open = |url: &str| File::new(&reylo_engine_core::url::sqlite_target(url, &dir).unwrap()).open().and_then(|db| db.query_row("select count(*) from users", [], |r| r.get::<_, i64>(0)));
        assert_eq!(open("sqlite:./my%20app.db").unwrap(), 1);
        assert_eq!(open("sqlite:./my%20app.db?immutable=1").unwrap(), 1);
        // sqlx's `mode=rwc` reads, and creates no missing file.
        assert_eq!(open("sqlite://my%20app.db?mode=rwc").unwrap(), 1);
        assert!(open("sqlite://missing.db?mode=rwc").is_err());
        assert!(!dir.join("missing.db").exists());
        // An option SQLite reads reaches it: a VFS it lacks is refused by name.
        assert!(open("sqlite:./my%20app.db?vfs=no-such-vfs").unwrap_err().to_string().contains("no-such-vfs"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Another file is told from the one whose place it took with its directory, which moves neither
    /// one's times: here two with the same size and count of changes, given the same times.
    #[cfg(unix)]
    #[test]
    fn a_file_whose_directory_took_anothers_place_does_not_stand_as_it() {
        let dir = std::env::temp_dir().join(format!("reylo-swapped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, ddl) in [("current", "create table t (a integer not null) strict"), ("next", "create table t (a text) strict")] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            Db::open(dir.join(name).join("app.db")).unwrap().execute_batch(ddl).unwrap();
        }
        let file = ReadableFile::new(dir.join("current/app.db").to_str().unwrap());
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        let before = file.stands(later).unwrap();
        assert!(before == file.stands(later).unwrap());
        std::fs::rename(dir.join("current"), dir.join("old")).unwrap();
        std::fs::rename(dir.join("next"), dir.join("current")).unwrap();
        let mut after = file.stands(later).unwrap();
        let (_, modified, changed) = before.file.1.unwrap();
        let (times, identity) = changed.unwrap();
        let stood = after.file.1.as_mut().unwrap();
        stood.1 = modified;
        stood.2.as_mut().unwrap().0 = times;
        assert!(before != after);
        // Nothing else tells them apart.
        after.file.1.as_mut().unwrap().2.as_mut().unwrap().1 = identity;
        assert!(before == after);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_held_file_is_read_through_a_copy_of_its_own_removed_with_the_connection() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.db");
        // The app's connection: the rows committed to the log alone, and the file held as Turso's engine holds it.
        let app = Db::open(&path).unwrap();
        app.execute_batch("pragma journal_mode = wal; pragma wal_autocheckpoint = 0; create table users (id integer primary key); insert into users values (1); pragma locking_mode = exclusive; begin exclusive; commit;").unwrap();
        let file = File::new(path.to_str().unwrap());
        let db = file.open().unwrap();
        assert!(file.held.get());
        assert_eq!(db.query_row("select count(*) from users", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let copies = file.copies.borrow().as_ref().unwrap().dir.clone();
        assert!(copies.join("db").exists());
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&copies).unwrap().permissions()) & 0o777, 0o700);
        drop(db);
        drop(file);
        assert!(!copies.exists());
        drop(app);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_held_file_mid_transaction_is_read_as_its_last_commit_and_its_copy_kept_while_it_stands() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-journal-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.db");
        // The app's connection, in rollback-journal mode: 2,000 committed rows, then a transaction
        // rewriting each one, whose pages a one-page cache has already spilled into the file, with
        // the hot journal beside it.
        let app = Db::open(&path).unwrap();
        app.execute_batch("pragma journal_mode = delete; create table users (id integer primary key, name text); insert into users with recursive n(i) as (select 1 union all select i + 1 from n where i < 2000) select i, 'old' || hex(randomblob(200)) from n; pragma cache_size = 1; pragma locking_mode = exclusive; begin; update users set name = 'new' || substr(name, 4);").unwrap();
        assert!(std::path::Path::new(&format!("{}-journal", path.display())).exists());
        let file = File::new(path.to_str().unwrap());
        let db = file.open().unwrap();
        assert!(file.held.get());
        // The copy is the file as of its last commit: none of the rows the transaction rewrote.
        let rewritten = |db: &Db| db.query_row("select count(*) from users where name like 'new%'", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(rewritten(&db), 0);
        assert_eq!(db.query_row("pragma integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
        drop(db);
        // The file was written within the last second, so its copy is not kept: the next request
        // copies it again, and once the file has settled, that copy is kept while it stands.
        assert!(file.copies.borrow().as_ref().unwrap().made.is_none());
        let settled = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
        for written in [path.clone(), dir.join("app.db-journal")] {
            std::fs::File::options().write(true).open(written).unwrap().set_modified(settled).unwrap();
        }
        drop(file.open().unwrap());
        assert!(file.copies.borrow().as_ref().unwrap().made.is_some());
        // A mark made in the kept copy is what the next request reads, where a new copy would not have it.
        let copy = file.copies.borrow().as_ref().unwrap().dir.join("db");
        Db::open(&copy).unwrap().execute("update users set name = 'kept' where id = 1", []).unwrap();
        let db = file.open().unwrap();
        assert_eq!(db.query_row("select name from users where id = 1", [], |r| r.get::<_, String>(0)).unwrap(), "kept");
        assert_eq!(rewritten(&db), 0);
        drop(db);
        drop(file);
        drop(app);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_connection_kept_for_the_next_statement_is_given_again_only_where_it_reads_what_a_new_one_would() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-reopen-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.db");
        const SCHEMA: &str = "create table users (id integer primary key, email text not null) strict;";
        Db::open(&path).unwrap().execute_batch(SCHEMA).unwrap();
        // A file written well before it is opened, so that a write since moves its time on any clock.
        let written_before = |path: &std::path::Path| std::fs::File::options().write(true).open(path).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(10)).unwrap();
        written_before(&path);
        let file = File::new(path.to_str().unwrap());
        // A connection is told by a setting of its own, which a new one doesn't have.
        let marked = |db: Db| {
            db.pragma_update(None, "cache_size", 77).unwrap();
            db
        };
        let kept = |db: &Db| db.query_row("pragma cache_size", [], |r| r.get::<_, i64>(0)).unwrap() == 77;
        let scans = |db: &Db| sqlite_scans(db, "select id from users where email = ?1", Scope::WithKeys, None).unwrap().len();
        let db = marked(file.open().unwrap());
        assert_eq!(scans(&db), 1);
        // One unwritten since is given again.
        let db = file.reopen(Some(db)).unwrap();
        assert!(kept(&db));
        // A file written since, its schema changed, is read by a new connection.
        Db::open(&path).unwrap().execute_batch("create index users_email on users (email)").unwrap();
        let db = file.reopen(Some(db)).unwrap();
        assert!(!kept(&db));
        assert_eq!(scans(&db), 0);
        // So is one copied over the database in place, its size and its header's count of changes
        // as they were, which SQLite reads no change in.
        #[cfg(unix)]
        {
            let (old, new) = (dir.join("old.db"), dir.join("new.db"));
            for (file, column) in [(&old, "old_column"), (&new, "new_column")] {
                Db::open(file).unwrap().execute_batch(&format!("create table t ({column} integer)")).unwrap();
            }
            written_before(&old);
            let copied = File::new(old.to_str().unwrap());
            let columns = |db: &Db| db.query_row("select group_concat(name) from pragma_table_info('t')", [], |r| r.get::<_, String>(0)).unwrap();
            let db = marked(copied.open().unwrap());
            assert_eq!(columns(&db), "old_column");
            std::fs::copy(&new, &old).unwrap();
            assert_eq!(columns(&db), "old_column", "SQLite reads no change");
            let db = copied.reopen(Some(db)).unwrap();
            assert!(!kept(&db));
            assert_eq!(columns(&db), "new_column");
        }
        // A file put in the path's place is read by a new connection, and so is the file a link
        // to the database is pointed at since.
        #[cfg(unix)]
        let db = {
            let next = dir.join("next.db");
            Db::open(&next).unwrap().execute_batch(SCHEMA).unwrap();
            std::fs::rename(&next, &path).unwrap();
            let db = file.reopen(Some(db)).unwrap();
            assert!(!kept(&db));
            assert_eq!(scans(&db), 1);
            let link = dir.join("current.db");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            let linked = File::new(link.to_str().unwrap());
            let other = marked(linked.open().unwrap());
            assert_eq!(scans(&other), 1);
            let indexed = dir.join("indexed.db");
            Db::open(&indexed).unwrap().execute_batch(&format!("{SCHEMA} create index users_email on users (email);")).unwrap();
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&indexed, &link).unwrap();
            let other = linked.reopen(Some(other)).unwrap();
            assert!(!kept(&other));
            assert_eq!(scans(&other), 0);
            marked(db)
        };
        // A lock another process takes sends the next statement to a copy, whose connection is
        // given again while the copy stands, once the file has settled.
        let app = Db::open(&path).unwrap();
        app.execute_batch("pragma locking_mode = exclusive; begin exclusive;").unwrap();
        let db = file.reopen(Some(db)).unwrap();
        assert!(file.held.get() && !kept(&db));
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(10)).unwrap();
        let db = marked(file.reopen(Some(db)).unwrap());
        assert!(file.copies.borrow().as_ref().unwrap().made.is_some());
        let db = file.reopen(Some(db)).unwrap();
        assert!(file.held.get() && kept(&db));
        // A copy made again, of a file written since, is read by a new connection.
        app.execute_batch("insert into users (email) values ('a'); commit; begin exclusive;").unwrap();
        let db = file.reopen(Some(marked(db))).unwrap();
        assert!(file.held.get() && !kept(&db));
        assert_eq!(db.query_row("select count(*) from users", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        // And once the lock is gone, the file is read itself again.
        drop(app);
        let db = file.reopen(Some(marked(db))).unwrap();
        assert!(!file.held.get() && !kept(&db));
        // A file opened `immutable` reads no change made since, so no connection to it is given
        // again, however the option is spelled: SQLite decodes an option's name.
        Db::open(&path).unwrap().execute_batch("drop index if exists users_email").unwrap();
        for option in ["immutable=1", "immut%61ble=1"] {
            Db::open(&path).unwrap().execute_batch("create index users_by_email on users (email)").unwrap();
            let fixed = File::new(&reylo_engine_core::url::sqlite_target(&format!("sqlite:./app.db?{option}"), &dir).unwrap());
            let other = marked(fixed.open().unwrap());
            assert_eq!(scans(&other), 0, "{option}");
            Db::open(&path).unwrap().execute_batch("drop index users_by_email").unwrap();
            let other = fixed.reopen(Some(other)).unwrap();
            assert!(!kept(&other), "{option}");
            assert_eq!(scans(&other), 1, "{option}");
        }
        drop(db);
        drop(file);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Each table and view a generator's read of the catalog found, with each column's name and the
    /// kind of type its analysis gave it (`unknown` where no analysis answered).
    fn shape(tables: Vec<crate::schema::SchemaTable>) -> Vec<(String, Vec<String>)> {
        let kind = |c: &crate::schema::SchemaColumn| serde_json::to_value(&c.ty).unwrap()["kind"].as_str().unwrap_or_default().to_string();
        tables.into_iter().map(|t| (t.name.clone(), t.columns.iter().map(|c| format!("{} {}", c.name, kind(c))).collect())).collect()
    }

    /// Tables and their columns, as [`shape`] gives them.
    fn named(tables: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
        tables.iter().map(|(name, columns)| (name.to_string(), columns.iter().map(|c| c.to_string()).collect())).collect()
    }

    #[test]
    fn a_catalog_is_read_on_one_connection_and_again_where_its_schema_moved_with_no_writer_kept_waiting() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-catalog-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for journal in ["wal", "delete"] {
            let path = dir.join(format!("{journal}.db"));
            let app = Db::open(&path).unwrap();
            // A table of the app's own may bear the name of the pragma's table the stamp could be read from.
            app.execute_batch(&format!("pragma journal_mode = {journal}; create table users (id integer primary key, email text not null) strict; create table pragma_schema_version (schema_version integer) strict; insert into pragma_schema_version values (7);")).unwrap();
            // The app's writer waits on no lock: one the read held between its statements would fail its DDL at once.
            app.busy_timeout(std::time::Duration::ZERO).unwrap();
            let mut session = Session::open(path.to_str().unwrap(), &dir).unwrap();
            // Single queries, unlike the statements of one catalog read, share no connection.
            assert_eq!(session.query("select schema_version from main.pragma_schema_version").unwrap(), vec![vec![json!(7)]], "{journal}");
            session.query("pragma cache_size = 77").unwrap();
            assert_ne!(session.query("pragma cache_size").unwrap()[0][0], json!(77), "{journal}");
            assert!(matches!(session.query("select * from missing"), Err(Failure::Error(_))), "{journal}");
            // The session's answers, given before a column was added, are not the read's: the read
            // types the column.
            assert_eq!(session.analyze("select * from users").unwrap().columns.len(), 2);
            app.execute_batch("alter table users add column bio text;").unwrap();
            let cache_size = |catalog: &mut Catalog<'_>| catalog.query("pragma cache_size").map(|rows| rows[0][0].clone());
            let mut reads = 0;
            let read = session.catalog(|catalog| {
                reads += 1;
                // Each read is a connection of its own, and each of its statements is on it: a setting
                // its first makes is there for its last.
                assert_ne!(cache_size(catalog)?, json!(77), "{journal}");
                catalog.query("pragma cache_size = 77")?;
                // Another connection changes the schema once the first read has begun.
                if reads == 1 {
                    app.execute_batch("create table tags (id integer primary key) strict;").unwrap();
                }
                let tables = crate::schema::read_sqlite_tables(catalog)?;
                assert_eq!(cache_size(catalog)?, json!(77), "{journal}");
                Ok(tables)
            });
            let expected = named(&[("pragma_schema_version", &["schema_version integer"]), ("tags", &["id integer"]), ("users", &["id integer", "email string", "bio string"])]);
            assert_eq!((reads, shape(read.unwrap())), (2, expected), "{journal}");
            // A schema that moves under every read leaves none standing, and its writer never waits.
            let mut reads = 0;
            let read = session.catalog(|catalog| {
                reads += 1;
                let tables = crate::schema::read_sqlite_tables(catalog);
                app.execute_batch(&format!("create table made_{reads} (id integer);")).unwrap();
                tables
            });
            assert_eq!(reads, CATALOG_READS, "{journal}");
            assert_eq!(read.unwrap_err().to_string(), format!("the schema changed during each of {CATALOG_READS} reads of it"));
            drop(session);
            drop(app);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_catalog_read_that_met_a_lock_is_read_again_and_one_whose_path_moved_reads_the_file_it_opened_whole() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-catalog-moves-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let made = |name: &str, schema: &str| {
            let path = dir.join(name);
            let _ = std::fs::remove_file(&path);
            Db::open(&path).unwrap().execute_batch(schema).unwrap();
            path
        };
        let path = made("app.db", "create table users (id integer primary key, email text not null) strict;");
        let users = named(&[("users", &["id integer", "email string"])]);
        // A lock another process holds for a while during the read, in rollback-journal mode, ends the
        // read even where it is gone by the read's end; the next reads the file itself. One it holds
        // still is read past through a copy.
        for (held, released) in [(false, true), (true, false)] {
            let mut session = Session::open(path.to_str().unwrap(), &dir).unwrap();
            let app = Db::open(&path).unwrap();
            // In exclusive locking mode a commit keeps the lock, as an engine that holds the file does.
            if held {
                app.execute_batch("pragma locking_mode = exclusive;").unwrap();
            }
            let mut reads = 0;
            let read = session.catalog(|catalog| {
                reads += 1;
                if reads > 1 {
                    return crate::schema::read_sqlite_tables(catalog);
                }
                app.execute_batch("begin exclusive;").unwrap();
                let tables = crate::schema::read_sqlite_tables(catalog);
                if released {
                    app.execute_batch("commit;").unwrap();
                }
                tables
            });
            assert_eq!((reads, shape(read.unwrap())), (2, users.clone()), "held: {held}");
            assert_eq!(session.connection.file.held.get(), held);
        }
        // A file put in the path's place during the read, or a link to it pointed at another, leaves
        // the read with the file it opened, whole, as a read that ended before it would be.
        #[cfg(unix)]
        {
            let mut session = Session::open(path.to_str().unwrap(), &dir).unwrap();
            let mut reads = 0;
            let read = session.catalog(|catalog| {
                reads += 1;
                std::fs::rename(made("next.db", "create table accounts (id integer primary key) strict;"), &path).unwrap();
                crate::schema::read_sqlite_tables(catalog)
            });
            assert_eq!((reads, shape(read.unwrap())), (1, users));
            let link = dir.join("current.db");
            let _ = std::fs::remove_file(&link);
            std::os::unix::fs::symlink(&path, &link).unwrap();
            let other = made("other.db", "create table invoices (id integer primary key, cents integer) strict;");
            let mut session = Session::open(link.to_str().unwrap(), &dir).unwrap();
            let mut reads = 0;
            let read = session.catalog(|catalog| {
                reads += 1;
                std::fs::remove_file(&link).unwrap();
                std::os::unix::fs::symlink(&other, &link).unwrap();
                crate::schema::read_sqlite_tables(catalog)
            });
            assert_eq!((reads, shape(read.unwrap())), (1, named(&[("accounts", &["id integer"])])));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A connection of the program to a file, as a host opens one.
    struct Host {
        runtime: tokio::runtime::Runtime,
        program: Sqlite,
        conn: Value,
    }

    impl Host {
        fn open(path: &std::path::Path) -> Host {
            let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let mut program = Sqlite::default();
            let opened = runtime.block_on(program.serve(&json!({ "op": "open", "url": path.to_str().unwrap() }))).unwrap();
            Host { runtime, program, conn: opened["conn"].clone() }
        }

        fn runs(&self, sql: &[&str], plans: bool) -> Vec<Value> {
            sql.iter().map(|sql| json!({ "op": "run", "conn": self.conn, "sql": sql, "scans": plans })).collect()
        }

        /// The answers to the runs of `sql` sent together, as one window.
        fn together(&mut self, sql: &[&str], plans: bool) -> Vec<Value> {
            let runs = self.runs(sql, plans);
            self.runtime.block_on(self.program.serve_runs(&runs)).unwrap()
        }

        /// The answers to the runs of `sql`, each sent alone.
        fn alone(&mut self, sql: &[&str], plans: bool) -> Vec<Value> {
            self.runs(sql, plans).iter().map(|run| self.runtime.block_on(self.program.serve(run)).unwrap()).collect()
        }

        /// What a host sends once the schema's fingerprint moved.
        fn forget(&mut self) {
            self.runtime.block_on(self.program.serve(&json!({ "op": "forget", "conn": self.conn })));
        }
    }

    #[test]
    fn runs_sent_together_share_one_open_of_the_file_and_are_answered_as_each_alone() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-window-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        const SCHEMA: &str = "create table orgs (id integer primary key, name text not null) strict;
             create table users (id integer primary key, org_id integer not null references orgs on delete cascade, email text not null) strict;
             create table audit (id integer primary key, org_name text not null) strict;
             create trigger orgs_renamed after update of name on orgs begin update audit set org_name = new.name where org_name = old.name; end;
             create table models (name text, provider text) strict;
             create table calls (id integer primary key, model text) strict;";
        // A window: a lookup by key, filters no index serves, a foreign key's action and a trigger,
        // a join SQLite builds an automatic index for, statements it refuses, and commands, two of
        // which would turn the action and the automatic index off in every later plan on a
        // connection that prepared them.
        let window = [
            "select id, name from orgs where id = :id",
            "select id from users where email = :email",
            "pragma foreign_keys = off",
            "delete from orgs where id = :id",
            "pragma automatic_index = off",
            "select c.id, m.provider from calls c join models m on m.name = c.model",
            "update orgs set name = :name where id = :id",
            "select nope from orgs",
            "begin",
            "insert into orgs (name) values (:name)",
            "select id from users where org_id = :org",
        ];
        let notes = |answers: &[Value], at: usize| -> Vec<String> { answers[at]["analysis"]["notes"].as_array().map(|notes| notes.iter().filter_map(|n| n.as_str()).filter(|n| crate::scans::is_note(n)).map(String::from).collect()).unwrap_or_default() };
        for wal in [false, true] {
            let path = dir.join(format!("app-{wal}.db"));
            let log = std::path::PathBuf::from(format!("{}-wal", path.display()));
            let app = Db::open(&path).unwrap();
            app.execute_batch(&format!("{}{SCHEMA}", if wal { "pragma journal_mode = wal;" } else { "" })).unwrap();
            // What the window steps around: a PRAGMA's flag, set as SQLite prepares it, holds for
            // every later plan on the connection that prepared it.
            let db = File::new(path.to_str().unwrap()).open().unwrap();
            assert_eq!(sqlite_scans(&db, "delete from orgs where id = ?1", Scope::WithKeys, Some("orgs")).unwrap().len(), 1);
            sqlite_scans(&db, "pragma foreign_keys = off", Scope::WithKeys, None).unwrap();
            assert_eq!(sqlite_scans(&db, "delete from orgs where id = ?1", Scope::WithKeys, Some("orgs")).unwrap().len(), 0);
            drop(db);
            let mut host = Host::open(&path);
            for plans in [true, false] {
                assert_eq!(host.together(&window, plans), Host::open(&path).alone(&window, plans), "wal: {wal}, plans: {plans}");
            }
            let first = host.together(&window, true);
            // SQLite refuses one statement, which has no plan; the commands have none to refuse, and each is planned.
            let refused = |at: usize| first[at]["analysis"]["diagnostics"].as_array().is_some_and(|d| !d.is_empty());
            assert_eq!([2, 4, 7, 8].map(refused), [false, false, true, false], "{first:?}");
            for (at, read) in [(1, "users: no index serves its filter"), (3, "users: no index serves its foreign key to orgs on org_id"), (5, ": no index serves its join"), (6, "audit: no index serves its filter"), (10, "users: no index serves its filter")] {
                assert!(notes(&first, at).iter().any(|n| n.contains(read)), "{}: {:?}", window[at], notes(&first, at));
            }
            // The next window opens the file afresh: an index made since serves its filter.
            app.execute_batch("create index users_email on users (email)").unwrap();
            assert_eq!(notes(&host.together(&window, true), 1), Vec::<String>::new());
            host.forget();
            assert_eq!(host.together(&window, true), Host::open(&path).alone(&window, true), "wal: {wal}, an index made");
            // Nothing holds the file once a window is answered: the app's last connection closes the
            // log, which a connection still open in WAL mode would keep.
            drop(app);
            assert!(!wal || !log.exists());
            // A file put in the path's place, with an index of other columns, is the one read next.
            let next = dir.join(format!("next-{wal}.db"));
            Db::open(&next).unwrap().execute_batch(&format!("{SCHEMA} create index users_org on users (org_id);")).unwrap();
            std::fs::rename(&next, &path).unwrap();
            let replaced = host.together(&window, true);
            assert_eq!((notes(&replaced, 1).len(), notes(&replaced, 10).len()), (1, 0), "wal: {wal}");
            host.forget();
            assert_eq!(host.together(&window, true), Host::open(&path).alone(&window, true), "wal: {wal}, the file replaced");
            // A file another process holds is read through a copy, which a window shares as well.
            let app = Db::open(&path).unwrap();
            app.execute_batch(&format!("{}pragma locking_mode = exclusive; begin exclusive;", if wal { "pragma journal_mode = wal;" } else { "" })).unwrap();
            let held = host.together(&window, true);
            assert!(host.program.connections.values().all(|c| c.file.held.get()));
            assert_eq!(held, Host::open(&path).alone(&window, true), "wal: {wal}, the file held");
            drop(host);
            drop(app);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A lease carries one connection from a statement's analysis to its plan and the schema read
    /// after it, and on to the next statement's, for a window of statements, as `reylo generate`
    /// makes those requests; each request reads what the same request alone reads, through a new
    /// connection, whatever changes between them: an index or a column made, a host's PRAGMA on
    /// its own connection, the file deleted and built again (which Windows refuses while it is
    /// open), another process's lock. The plan of a command, the end of a window and another
    /// session each give the next request a new connection, and nothing holds the file once its
    /// owner lets a finished window go.
    #[cfg(unix)]
    #[test]
    fn a_lease_reads_each_request_as_one_alone_does_and_lets_the_file_go_after_its_window() {
        let _turn = TURNS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("reylo-sqlite-lease-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        const SCHEMA: &str = "create table orgs (id integer primary key, name text not null) strict;
             create table users (id integer primary key, org_id integer not null references orgs on delete cascade, email text not null) strict;
             create table models (name text, provider text) strict;
             create table calls (id integer primary key, model text) strict;";
        // Two windows' worth: a lookup, a command that would turn a foreign key's action off in every
        // later plan on the connection that prepared it, that action, a statement SQLite refuses,
        // and a join SQLite builds an automatic index for.
        let statements = ["select id, email from users where email = :email", "pragma foreign_keys = off", "delete from orgs where id = :id", "select nope from orgs", "select c.id, m.provider from calls c join models m on m.name = c.model"];
        let window: Vec<&str> = statements.iter().copied().cycle().take(crate::WINDOW + 2).collect();
        // Each request made through the lease and alone, which must answer alike.
        struct Both {
            leased: Session,
            lease: Lease,
            alone: Session,
        }
        impl Both {
            fn analyze(&mut self, sql: &str) -> Analysis {
                let value = |r: &Result<Analysis, Failure>| r.as_ref().map(|a| serde_json::to_value(a).unwrap()).map_err(|e| e.to_string());
                let (leased, alone) = (self.lease.analyze(&mut self.leased, sql), self.alone.analyze(sql));
                assert_eq!(value(&leased), value(&alone), "{sql}");
                leased.unwrap()
            }
            fn scans(&mut self, analysis: &Analysis) -> Planned {
                let (leased, alone) = (self.lease.scans(&mut self.leased, analysis), self.alone.scans(analysis));
                assert_eq!(leased.as_ref().map_err(|e| e.to_string()), alone.as_ref().map_err(|e| e.to_string()));
                leased.unwrap()
            }
            fn schema(&mut self) -> crate::Schema {
                let (leased, alone) = (self.lease.schema(&mut self.leased), self.alone.schema());
                assert_eq!(leased.as_ref().map_err(|e| e.to_string()), alone.as_ref().map_err(|e| e.to_string()));
                leased.unwrap()
            }
            /// What a host sends once the schema's fingerprint moved.
            fn forget(&mut self) {
                self.leased.forget();
                self.alone.forget();
            }
            /// Marks the lease's connection by a setting of its own, which a new one doesn't have.
            fn mark(&self) {
                self.lease.kept.as_ref().expect("a connection kept").pragma_update(None, "cache_size", 77).unwrap();
            }
            fn kept(&self) -> bool {
                self.lease.kept.as_ref().is_some_and(|db| db.query_row("pragma cache_size", [], |r| r.get::<_, i64>(0)).unwrap() == 77)
            }
        }
        for wal in [false, true] {
            let path = dir.join(format!("app-{wal}.db"));
            let log = std::path::PathBuf::from(format!("{}-wal", path.display()));
            let mode = if wal { "pragma journal_mode = wal;" } else { "" };
            let mut app = Some(Db::open(&path).unwrap());
            app.as_ref().unwrap().execute_batch(&format!("{mode}{SCHEMA}")).unwrap();
            let open = || Session::open(path.to_str().unwrap(), &dir).unwrap();
            // The host sees the same filter as before through a lease, a window or a
            // fresh session. Only the CLI asks for the parent of a foreign key check.
            let sql = statements[2];
            let mut host = open();
            let analysis = host.analyze(sql).unwrap();
            let plan = host.scans(&analysis).unwrap();
            assert_eq!(plan.scans[0].message("SQLite"), "SQLite reads every row of users: no index serves its filter on org_id");
            assert_eq!(Lease::default().scans(&mut host, &analysis).unwrap(), plan);
            assert_eq!(host.analyze_window(&[sql]).pop().unwrap().unwrap().1.unwrap(), plan);
            let report = Lease::default().scan_report(&mut host, &analysis).unwrap();
            assert_eq!(report.scans[0].foreign_key.as_deref(), Some("orgs"));
            assert_eq!(host.analyze_window_with_reports(&[sql]).pop().unwrap().unwrap().1.unwrap(), report);
            drop(host);
            let mut both = Both { leased: open(), lease: Lease::default(), alone: open() };
            let scans = |planned: &Planned| planned.scans.iter().map(|s| s.table.clone()).collect::<Vec<_>>();
            let mut rebuilt = None;
            for (at, sql) in window.iter().enumerate() {
                let before = both.lease.kept.is_some();
                if before {
                    both.mark();
                }
                let analysis = both.analyze(sql);
                // The first statement of each window reads through a new connection, and so does the
                // first after the file was built again; the rest read through the one the request
                // before left, where it left one. (A copy of a locked file is read through its
                // connection again only once the file has settled, which `open_copy`'s test covers.)
                let new = at % crate::WINDOW == 0 || at == 4;
                if at <= crate::WINDOW {
                    assert_eq!(both.kept(), before && !new, "{at}: {sql}");
                }
                match at {
                    // An index made between a statement's analysis and its plan serves the plan, on
                    // the same connection in WAL mode, where it is written to the log, and on a new
                    // one where it is written to the file.
                    0 => {
                        app.as_ref().unwrap().execute_batch("create index users_email on users (email)").unwrap();
                        both.mark();
                        assert_eq!(scans(&both.scans(&analysis)), Vec::<String>::new());
                        assert_eq!(both.kept(), wal);
                    }
                    // A command's plan gives its connection to none, and the delete after it still
                    // reaches the users its action deletes.
                    1 => {
                        both.scans(&analysis);
                        assert!(both.lease.kept.is_none());
                    }
                    2 => {
                        assert_eq!(scans(&both.scans(&analysis)), ["users"]);
                        // A column made between the plan and the schema read moves the schema the read finds.
                        let read = both.schema();
                        app.as_ref().unwrap().execute_batch("alter table orgs add column plan text").unwrap();
                        let moved = both.schema();
                        assert!(moved.fingerprint != read.fingerprint && moved.stamp > read.stamp);
                        both.forget();
                        // A host's query runs on a connection of its own (`Op::Query`), and leaves
                        // the lease's as it was.
                        both.mark();
                        both.leased.connection.file.open().unwrap().execute_batch("pragma foreign_keys = off").unwrap();
                        assert!(both.kept());
                    }
                    3 => assert!(!analysis.diagnostics.is_empty(), "{sql}"),
                    // The file built again is the one read.
                    4 => {
                        assert_eq!(both.lease.kept.as_ref().unwrap().query_row("pragma user_version", [], |r| r.get::<_, i64>(0)).unwrap(), 7);
                        both.scans(&analysis);
                    }
                    _ if analysis.diagnostics.is_empty() => {
                        both.scans(&analysis);
                    }
                    _ => {}
                }
                let read = both.schema();
                // The owner lets a finished window go.
                if !both.lease.continues() {
                    both.lease = Lease::default();
                }
                if at == 3 {
                    // The file deleted and built again in its place, with the same schema.
                    drop(app.take());
                    std::fs::remove_file(&path).unwrap();
                    let _ = std::fs::remove_file(&log);
                    let db = Db::open(&path).unwrap();
                    db.execute_batch(&format!("{mode}{SCHEMA} create index users_email on users (email); alter table orgs add column plan text; pragma user_version = 7;")).unwrap();
                    app = Some(db);
                    rebuilt = Some(read.fingerprint);
                } else if at == 4 {
                    assert_eq!(rebuilt.as_ref(), Some(&read.fingerprint));
                } else if at == crate::WINDOW - 1 {
                    // A finished window holds nothing: the app's last connection closes the log, which
                    // a connection still open in WAL mode would keep, and another process may lock
                    // the file for itself, which the next statement reads a copy of.
                    assert!(both.lease.kept.is_none());
                    drop(app.take());
                    assert!(!wal || !log.exists());
                    let db = Db::open(&path).unwrap();
                    db.execute_batch(&format!("{mode}pragma locking_mode = exclusive; begin exclusive;")).unwrap_or_else(|e| panic!("wal: {wal}: {e}"));
                    app = Some(db);
                }
            }
            assert!(both.leased.connection.file.held.get());
            drop(app);
            // A lease given to another session reads that session's file, through a new connection.
            let other = dir.join(format!("other-{wal}.db"));
            Db::open(&other).unwrap().execute_batch("create table users (id integer primary key, handle text not null)").unwrap();
            let mut session = Session::open(other.to_str().unwrap(), &dir).unwrap();
            both.mark();
            let analysis = both.lease.analyze(&mut session, "select * from users").unwrap();
            assert!(!both.kept());
            assert_eq!(serde_json::to_value(&analysis).unwrap(), serde_json::to_value(Session::open(other.to_str().unwrap(), &dir).unwrap().analyze("select * from users").unwrap()).unwrap());
            assert_eq!(both.lease.session, session.id);
        }
        // A connection inside a transaction is given to no other request.
        let db = File::new(dir.join("app-false.db").to_str().unwrap()).open().unwrap();
        assert!(reusable(&db, None));
        db.execute_batch("begin").unwrap();
        assert!(!reusable(&db, None));
        drop(db);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod schema_tests {
    use super::{cache_fingerprint, schema, Db};

    /// A schema changed and changed back has the fingerprint it had, and another stamp, so a host
    /// that compares both tells it from one that never changed; a table of the file's own named for
    /// the pragma's table changes nothing of it.
    #[test]
    fn a_schema_changed_and_changed_back_keeps_its_fingerprint_and_moves_its_stamp() {
        let db = Db::open_in_memory().unwrap();
        db.execute_batch("create table t (a int); create table pragma_schema_version (schema_version integer); insert into pragma_schema_version values (7);").unwrap();
        let before = schema(&db).unwrap();
        assert_eq!(before, schema(&db).unwrap());
        db.execute_batch("create table x (b int); drop table x").unwrap();
        let after = schema(&db).unwrap();
        assert_eq!(before.fingerprint, after.fingerprint);
        assert!(after.stamp > before.stamp);
        db.execute_batch("alter table t add column b int").unwrap();
        assert_ne!(schema(&db).unwrap().fingerprint, after.fingerprint);
    }

    /// The analyses are named by the functions of the SQLite that reads the file too, which differ
    /// from one build of SQLite to another.
    #[test]
    fn the_cache_fingerprint_is_the_engines_with_the_programs_sources_and_its_sqlite() {
        assert_eq!(cache_fingerprint().len(), 16);
        assert_ne!(cache_fingerprint(), crate::engines::sqlite::FINGERPRINT);
        assert_ne!(cache_fingerprint(), crate::cache_fingerprint(crate::engines::sqlite::FINGERPRINT, &[]));
    }
}
