//! What running a SQLite statement may do ([`Capabilities`]), an upper bound, read from what SQLite
//! itself resolved the statement to rather than from a walk of its tree: the tables and views it
//! reads, through views too, and the one it writes; the `sqlite_sequence` an AUTOINCREMENT table's
//! insert writes; what each virtual table's module reaches; and a function whose code is the
//! host's, which the engine does not read. From the database's schema it adds the tables a foreign
//! key's action writes, and a trigger's body, which the engine does not read and so may touch any
//! table.

use crate::sqlite_tree::Tree;
use reylo_engine_core::api::{Analysis, DbError, Reading, Scope};
use crate::host::Host;
use reylo_engine_core::host::Lazy;
use reylo_engine_core::types::{Access, Capabilities, CapabilityTables, StatementKind};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// One row `('table', name)` for each table, `('trigger', table)` for each trigger, and `('key',
/// child, parent, on update, on delete)` for each foreign key, which spells its parent as it pleases.
pub const SCHEMA_QUERY: &str = "select 'table', name, null, null, null from sqlite_schema where type = 'table' \
    union all select 'trigger', tbl_name, null, null, null from sqlite_schema where type = 'trigger' \
    union all select 'key', m.name, f.\"table\", f.on_update, f.on_delete from sqlite_schema m join pragma_foreign_key_list(m.name) f where m.type = 'table'";

/// What a statement may do as far as the statement alone says ([`refine`] adds what the schema
/// says), and whether it does nothing but read: no table it names is written, it changes nothing the
/// database defines, no transaction and nothing on the connection, it reaches nothing past them,
/// and it writes no table it cannot name, which a write to one SQLite builds in and FTS3's
/// `optimize()` do and reading every table's pages does not.
pub fn of_statement(t: &Tree) -> (Capabilities, bool) {
    let mut capabilities = Capabilities::default();
    let mut unnamed_writes = false;
    // Every table and view SQLite resolved a name of the statement to, in a view it reads, a
    // subquery, a FILTER, an upsert or an UPDATE's FROM alike; a WITH query is no table.
    for table in t.tables.keys().chain(&t.views) {
        capabilities.touch(table.clone(), Access::Read);
    }
    // A virtual table is read through its module, which may reach further; a module's own table
    // (`json_each(…)`, `pragma_table_info`) is a call of the module, no table of the schema.
    for (name, table) in &t.virtual_tables {
        if !table.eponymous {
            capabilities.touch(name.clone(), Access::Read);
        }
        unnamed_writes |= module(&table.module, t, &mut capabilities);
    }
    if let Some(dml) = &t.dml {
        capabilities.touch(dml.table.clone(), Access::Write);
        // A write to a virtual table runs its module's code, which writes the tables that hold its
        // index (or, for `sqlite_dbpage`, any page), which the statement does not name.
        if t.virtual_tables.contains_key(&dml.table) {
            capabilities.unknown_tables();
            unnamed_writes = true;
        }
        // Only an insert takes a new AUTOINCREMENT key, and only into the table it names.
        if dml.kind == "insert" && t.tables.get(&dml.table).is_some_and(|info| info.autoincrement) {
            capabilities.touch("sqlite_sequence", Access::Write);
        }
    }
    // A function of the host's runs code the engine does not read (`load_extension`, which this
    // SQLite leaves out, is one where the host's SQLite has it): one the statement calls, in a view
    // it reads too; one the table's schema calls as the statement writes a row; and one a VIRTUAL
    // generated column calls, which SQLite computes where the statement reads it.
    let mut computes = false;
    t.each_node(&mut |n, _| {
        computes |= n.op == "column"
            && n.generated
            && n.table.as_ref().and_then(|table| t.host_tables.get(table)).zip(n.column.as_ref()).is_some_and(|(host, column)| host.columns.iter().any(|c| c.eq_ignore_ascii_case(column)));
    });
    if computes || t.host_calls || t.dml.as_ref().is_some_and(|dml| t.host_tables.get(&dml.table).is_some_and(|host| host.runs(dml.kind == "delete"))) {
        unread(&mut capabilities);
    }
    for name in &t.unsafe_calls {
        unnamed_writes |= unsafe_call(name, &mut capabilities);
    }
    let Capabilities { tables, ddl, transaction, session, external, reads: _, foreign_key_writes: _ } = &capabilities;
    let named_reads = match tables {
        CapabilityTables::Named(tables) => tables.values().all(|access| *access == Access::Read),
        CapabilityTables::Unknown(_) => true,
    };
    let reads = named_reads && !unnamed_writes && !ddl && !transaction && !session && !external;
    (capabilities, reads)
}

/// What a call of one of SQLite's own functions that it does not mark innocuous reaches past its
/// arguments, and whether it writes a table the statement cannot name. Most read only the virtual
/// table the statement passes them, which it names, or are aggregates SQLite leaves unmarked:
/// full-text search's and the R*Tree's functions, and the percentile extension's. FTS3's
/// `optimize()` merges the table's index, a write; `rtreecheck()` reads the R*Tree its argument
/// names; `fts3_tokenizer()` given a tokenizer registers it on the connection. Any other, which a
/// later SQLite may add, is taken to run code the engine does not read.
fn unsafe_call(name: &str, capabilities: &mut Capabilities) -> bool {
    match name {
        "match" | "bm25" | "highlight" | "snippet" | "offsets" | "matchinfo" | "fts5" | "fts5_get_locale" | "rtreenode" | "rtreedepth" | "geopoly_debug" | "median" | "percentile" | "percentile_cont" | "percentile_disc" => false,
        "optimize" => {
            capabilities.unknown_tables();
            true
        }
        "rtreecheck" => {
            capabilities.unknown_tables();
            false
        }
        "fts3_tokenizer" => {
            capabilities.session = true;
            false
        }
        _ => {
            unread(capabilities);
            true
        }
    }
}

/// What reading a virtual table reaches beyond the virtual table itself. A virtual table of a
/// module the replay lacks never prepares, so every module here is SQLite's own or one the replay
/// stands in for (libSQL's `vector_top_k`, sqlean's `generate_series`). Each reads its arguments
/// and the tables that hold its index, which the virtual table stands for, but for the ones that
/// read the database itself: a PRAGMA's, which reads what the PRAGMA does, and `dbstat` and
/// `sqlite_dbpage`, which read every table's pages.
/// Whether it writes a table the statement cannot name, as a PRAGMA's may.
fn module(module: &str, t: &Tree, capabilities: &mut Capabilities) -> bool {
    let module = module.to_ascii_lowercase();
    if let Some(name) = module.strip_prefix("pragma_") {
        // A PRAGMA's table form takes an argument only where it says what to read
        // ([`ARGUMENT_PRAGMAS`]), which sets nothing.
        return pragma(name, false, t.host_tables.values().any(|host| host.checks), capabilities);
    }
    if matches!(module.as_str(), "dbstat" | "sqlite_dbpage") {
        capabilities.unknown_tables();
    }
    false
}

/// The PRAGMAs that, read without a value, answer with a setting or the schema alone.
const SCHEMA_PRAGMAS: &[&str] = &[
    "table_info", "table_xinfo", "table_list", "index_list", "index_info", "index_xinfo", "foreign_key_list", "database_list", "collation_list", "function_list", "module_list", "pragma_list", "compile_options",
    "user_version", "application_id", "schema_version", "data_version", "page_count", "page_size", "max_page_count", "freelist_count", "encoding", "journal_mode", "journal_size_limit", "foreign_keys", "busy_timeout",
    "cache_size", "cache_spill", "synchronous", "temp_store", "auto_vacuum", "automatic_index", "case_sensitive_like", "cell_size_check", "checkpoint_fullfsync", "defer_foreign_keys", "fullfsync", "hard_heap_limit",
    "ignore_check_constraints", "legacy_alter_table", "locking_mode", "mmap_size", "query_only", "read_uncommitted", "recursive_triggers", "reverse_unordered_selects", "secure_delete", "soft_heap_limit", "threads", "trusted_schema", "writable_schema", "analysis_limit",
];

/// The PRAGMAs whose setting is the whole process's, not the connection's.
const PROCESS_PRAGMAS: &[&str] = &["hard_heap_limit", "soft_heap_limit", "temp_store_directory", "data_store_directory"];

/// The PRAGMAs that check the database, reading every table's rows and changing nothing.
const CHECK_PRAGMAS: &[&str] = &["integrity_check", "quick_check", "foreign_key_check"];

/// The PRAGMAs whose argument says what to read, or how much (a table, an index, how many errors
/// to report, `optimize`'s mask), and sets nothing. They are the ones SQLite gives an `arg` column
/// in their table-valued form, which no other PRAGMA's takes.
const ARGUMENT_PRAGMAS: &[&str] = &["table_info", "table_xinfo", "table_list", "index_list", "index_info", "index_xinfo", "foreign_key_list", "foreign_key_check", "integrity_check", "quick_check", "optimize"];

/// What a PRAGMA does, by its name and whether it is given a value, written as a command (`PRAGMA
/// x`, `PRAGMA x = v`, `PRAGMA x(v)`) or read as a table (`pragma_x`, `pragma_x(v)`), which runs
/// the command; and whether it may write a table it cannot name. `host_schema` says a table's
/// CHECK, index or generated column calls a function of the host's, which a check of the tables runs.
fn pragma(name: &str, value: bool, host_schema: bool, capabilities: &mut Capabilities) -> bool {
    // A value sets something: on the connection (`foreign_keys`), or in the file (`user_version`,
    // `journal_mode`); one that says what to read is no setting.
    if value && !ARGUMENT_PRAGMAS.contains(&name) {
        capabilities.session = true;
        capabilities.ddl = true;
        capabilities.external = PROCESS_PRAGMAS.contains(&name);
    }
    // A check reads every table's rows; any other PRAGMA but one of a setting or the schema may
    // also change the file (`optimize`, which may run ANALYZE, `wal_checkpoint`,
    // `incremental_vacuum`), with or without an argument.
    if host_schema && matches!(name, "integrity_check" | "quick_check") {
        unread(capabilities);
    }
    let changes = !SCHEMA_PRAGMAS.contains(&name) && !CHECK_PRAGMAS.contains(&name);
    if !SCHEMA_PRAGMAS.contains(&name) {
        capabilities.unknown_tables();
        capabilities.ddl |= changes;
    }
    changes
}

/// What a command (DDL, a PRAGMA, a transaction's control) does, by its first keyword, and for a
/// PRAGMA, by its name and whether it is given a value, as SQLite read them (`t.pragma`).
pub fn of_command(sql: &str, kind: &str, t: &Tree) -> Capabilities {
    let mut capabilities = Capabilities::default();
    match kind {
        "begin" | "commit" | "end" | "rollback" | "savepoint" | "release" => capabilities.transaction = true,
        "pragma" => {
            let read = t.pragma.as_ref();
            pragma(read.map_or("", |p| p.name.as_str()), read.is_some_and(|p| p.value), t.host_tables.values().any(|host| host.checks), &mut capabilities);
        }
        // A plan: no rows of a table.
        "explain" => {}
        // A database file, attached to the connection or let go.
        "attach" | "detach" => {
            capabilities.session = true;
            capabilities.external = true;
        }
        // `VACUUM INTO` writes another file.
        "vacuum" => {
            capabilities.ddl = true;
            capabilities.unknown_tables();
            capabilities.external = vacuums_into(sql);
        }
        "create" | "drop" | "alter" | "reindex" | "analyze" => {
            capabilities.ddl = true;
            capabilities.unknown_tables();
        }
        _ => {
            unread(&mut capabilities);
            capabilities.transaction = true;
        }
    }
    capabilities
}

/// Whether a VACUUM writes another file (`VACUUM INTO`), as SQLite's own grammar reads it
/// ([`syntax::sqlite`]): also where the grammar refuses the statement.
fn vacuums_into(sql: &str) -> bool {
    let tree = syntax::sqlite::parse_tree(sql);
    !tree.errors.is_empty() || tree.nodes.iter().any(|n| !n.leaf && n.end > n.start && syntax::sqlite::kind_name(n.kind) == "vinto")
}

/// The statement's capabilities, with what the database's schema adds to a write: a trigger on a
/// table it writes runs code the engine does not read; a foreign key's action writes the table
/// that refers to it, and its check reads the other side.
pub fn refine(analysis: &Analysis, host: &Host) -> Lazy<Option<Capabilities>> {
    let Some(mut capabilities) = analysis.capabilities.clone() else { return Some(None) };
    // The table the statement writes, whatever else its capabilities say: a trigger on it, or a
    // key's action, adds what they do though the tables it reads are not named. Code the engine does
    // not read already says all there is.
    let written: Vec<String> = analysis.tables.as_ref().map(|tables| tables.write.clone()).unwrap_or_default();
    let all = capabilities.tables_unknown() && capabilities.ddl && capabilities.session && capabilities.external;
    if written.is_empty() || all {
        return Some(Some(capabilities));
    }
    // Where the host cannot say the schema's keys, any table may have a trigger ([`Keys`]).
    let (keys, cascades) = (key_graph(host), changes_key(analysis, host));
    let (keys, cascades) = (keys?, cascades?);
    let mut host_tables = None;
    for Arrival { table, by, first } in keys.reach(&written, cascades) {
        // A row an action writes runs what its table's schema calls, as the statement's own do,
        // and a table the statement writes may be reached again by an action of another kind.
        if by != By::Statement {
            if host_tables.is_none() {
                host_tables = Some(crate::sqlite::host_tables(host)?);
            }
            if host_tables.iter().flatten().any(|(t, host)| t.eq_ignore_ascii_case(&table) && host.runs(by == By::Deleting)) {
                unread(&mut capabilities);
                return Some(Some(capabilities));
            }
        }
        if !first {
            continue;
        }
        capabilities.touch(table.clone(), Access::Write);
        if keys.triggered(&table) {
            unread(&mut capabilities);
            return Some(Some(capabilities));
        }
        // The check of a key the written table holds reads the table it refers to.
        for parent in keys.refers(&table) {
            capabilities.touch(parent.clone(), Access::Read);
        }
        // A change to a key the table holds sets off the key's action in the tables that refer to
        // it, which [`Keys::reach`] reaches, or its check, which reads them.
        if cascades {
            for (child, _) in keys.referred(&table).iter().filter(|(_, action)| action.is_none()) {
                capabilities.touch(child.clone(), Access::Read);
            }
        }
    }
    Some(Some(capabilities))
}

/// Whether a row the statement writes may change a key a foreign key refers to. An INSERT changes
/// none but as a REPLACE, which deletes the row it conflicts with (`INSERT OR REPLACE`, `REPLACE`,
/// or a key the table declares ON CONFLICT REPLACE, as SQLite parsed it), or an upsert's UPDATE
/// ([`crate::sqlite::may_cascade`]); a delete and an update may.
pub(crate) fn changes_key(analysis: &Analysis, host: &Host) -> Lazy<bool> {
    if analysis.kind != Some(StatementKind::Insert) {
        return Some(true);
    }
    crate::sqlite::may_cascade(analysis, host)
}

/// How a write reaches a table: by the statement, whose own table [`of_statement`] judged, or by a
/// key's action, which deletes its rows (ON DELETE CASCADE) or updates them (ON UPDATE CASCADE, SET
/// NULL, SET DEFAULT).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum By {
    Statement,
    Deleting,
    Updating,
}

/// One time a write reaches a table ([`Keys::reach`]): the table, as the schema spells it; how; and
/// whether the write reaches it for the first time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Arrival {
    pub table: String,
    pub by: By,
    pub first: bool,
}

/// What the schema says of one table: the tables its keys refer to, once for each of a key's
/// columns; the tables whose keys refer to it, each with how a change to the key reaches that
/// table: through the key's action, which writes it, or with none, through its check, which reads
/// it; and whether a trigger is on it.
#[derive(Debug, Default)]
struct Table {
    refers: Vec<String>,
    referred: Vec<(String, Option<By>)>,
    triggered: bool,
}

/// The schema's triggers and foreign keys, read once from the host's answer to [`SCHEMA_QUERY`] for
/// every round and statement that shares it ([`Host::read`]).
pub(crate) fn key_graph(host: &Host) -> Lazy<Arc<Keys>> {
    host.read(SCHEMA_QUERY, Vec::new(), Scope::Session)
}

/// The schema's triggers and foreign keys, from [`SCHEMA_QUERY`]'s rows, by table: found by its name
/// in ASCII lowercase, as SQLite matches a name whatever its case, and named as the schema spells it,
/// however a trigger or a foreign key does. A key to a table the schema lacks refers to none. A host
/// that refuses the query says nothing of them, so any table may have a trigger.
#[derive(Debug)]
pub(crate) struct Keys {
    tables: HashMap<String, Table>,
    /// Whether the host said what they are.
    said: bool,
}

impl Reading for Keys {
    fn read(rows: Result<&[Vec<Value>], &DbError>) -> Keys {
        rows.map_or_else(|_| Keys { tables: HashMap::new(), said: false }, Keys::of)
    }
}

impl Keys {
    fn of(rows: &[Vec<Value>]) -> Keys {
        #[cfg(test)]
        tests::GRAPHS.set(tests::GRAPHS.get() + 1);
        fn text(row: &[Value], k: usize) -> Option<&str> {
            row.get(k).and_then(Value::as_str)
        }
        let acts = |action: Option<&str>| action.is_some_and(|a| ["cascade", "set null", "set default"].iter().any(|act| a.eq_ignore_ascii_case(act)));
        let spelled: HashMap<String, &str> = rows.iter().filter(|row| text(row, 0) == Some("table")).filter_map(|row| text(row, 1)).map(|name| (name.to_ascii_lowercase(), name)).collect();
        let mut tables: HashMap<String, Table> = HashMap::with_capacity(spelled.len());
        for row in rows {
            match (text(row, 0), text(row, 1), text(row, 2)) {
                (Some("trigger"), Some(table), _) => tables.entry(table.to_ascii_lowercase()).or_default().triggered = true,
                (Some("key"), Some(child), Some(parent)) => {
                    let Some(parent) = spelled.get(&parent.to_ascii_lowercase()) else { continue };
                    let (on_update, on_delete) = (text(row, 3), text(row, 4));
                    let deletes = !acts(on_update) && on_delete.is_some_and(|d| d.eq_ignore_ascii_case("cascade"));
                    let action = (acts(on_update) || acts(on_delete)).then_some(if deletes { By::Deleting } else { By::Updating });
                    tables.entry(child.to_ascii_lowercase()).or_default().refers.push(parent.to_string());
                    tables.entry(parent.to_ascii_lowercase()).or_default().referred.push((child.to_string(), action));
                }
                _ => {}
            }
        }
        Keys { tables, said: true }
    }

    fn table(&self, table: &str) -> Option<&Table> {
        self.tables.get(&table.to_ascii_lowercase())
    }

    /// Whether a trigger may be on `table`.
    pub(crate) fn triggered(&self, table: &str) -> bool {
        !self.said || self.table(table).is_some_and(|t| t.triggered)
    }

    /// The tables the keys `table` holds refer to.
    fn refers(&self, table: &str) -> &[String] {
        self.table(table).map_or(&[], |t| &t.refers)
    }

    /// The tables whose keys refer to `table`, each with how a change to the key reaches it.
    fn referred(&self, table: &str) -> &[(String, Option<By>)] {
        self.table(table).map_or(&[], |t| &t.referred)
    }

    /// Each time a write to `written` reaches a table, in turn: the statement's own tables, and,
    /// where `cascades`, the tables each key's action writes when the write first reaches the table
    /// the key refers to, depth first, the last found first. A table reached again is reached by
    /// each action that reaches it, so that each is judged, and its keys are not followed again,
    /// which ends a cycle of keys.
    pub(crate) fn reach(&self, written: &[String], cascades: bool) -> Vec<Arrival> {
        let mut arrivals = Vec::new();
        let mut seen = HashSet::new();
        let mut todo: Vec<(String, By)> = written.iter().map(|table| (table.clone(), By::Statement)).collect();
        while let Some((table, by)) = todo.pop() {
            let first = seen.insert(table.to_ascii_lowercase());
            if first && cascades {
                todo.extend(self.referred(&table).iter().filter_map(|(child, action)| action.map(|by| (child.clone(), by))));
            }
            arrivals.push(Arrival { table, by, first });
        }
        arrivals
    }
}

/// Code the engine does not read, which may touch any table, change what the database defines or
/// the connection, and reach past it.
fn unread(capabilities: &mut Capabilities) {
    capabilities.unknown_tables();
    capabilities.ddl = true;
    capabilities.session = true;
    capabilities.external = true;
}

#[cfg(test)]
mod tests {
    use super::*;
    use reylo_engine_core::api::NoDescribe;
    use reylo_engine_core::replay::{self, AnswerCache, Answerer};
    use serde_json::json;

    std::thread_local! {
        /// How many times [`Keys::of`] built a graph.
        pub(super) static GRAPHS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// A database's answers, as the host's SQLite gives them, with each query the engine asked, and
    /// an error for each that names `refused`.
    struct File {
        db: rusqlite::Connection,
        asked: Vec<String>,
        refused: Option<&'static str>,
    }

    impl Answerer<NoDescribe> for File {
        type Error = std::convert::Infallible;

        fn describe(&mut self, _: &str) -> Result<Result<NoDescribe, DbError>, Self::Error> {
            unreachable!("SQLite prepares inside the engine")
        }

        fn query(&mut self, sql: &str, params: &[Value]) -> Result<Result<Vec<Vec<Value>>, DbError>, Self::Error> {
            assert!(params.is_empty(), "{sql}");
            self.asked.push(sql.to_string());
            if self.refused.is_some_and(|refused| sql.contains(refused)) {
                return Ok(Err(DbError { message: "no such table".into(), code: None, position: None }));
            }
            let value = |v: rusqlite::types::ValueRef| match v {
                rusqlite::types::ValueRef::Integer(i) => json!(i),
                rusqlite::types::ValueRef::Real(f) => json!(f),
                rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                rusqlite::types::ValueRef::Null | rusqlite::types::ValueRef::Blob(_) => Value::Null,
            };
            let rows = self.db.prepare(sql).and_then(|mut stmt| {
                let n = stmt.column_count();
                stmt.query_map([], |row| (0..n).map(|i| row.get_ref(i).map(value)).collect::<rusqlite::Result<Vec<_>>>())?.collect::<rusqlite::Result<Vec<_>>>()
            });
            Ok(rows.map_err(|e| DbError { message: e.to_string(), code: None, position: None }))
        }
    }

    impl File {
        fn of(schema: &str) -> File {
            let db = rusqlite::Connection::open_in_memory().unwrap();
            db.execute_batch(schema).unwrap();
            File { db, asked: Vec::new(), refused: None }
        }

        /// The statement's analysis, the answers kept from the statements before it.
        fn analyze(&mut self, sql: &str, cache: &mut AnswerCache<NoDescribe>) -> Analysis {
            let analysis = replay::run::<crate::Sqlite, _>(sql, self, cache).unwrap();
            assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
            analysis
        }
    }

    /// The tables capabilities name, each with what the statement may do to it, or `None` where they
    /// can't name them; and the tables its errors may name, or `None` where any error may be raised.
    fn facts(analysis: &Analysis) -> (Option<Vec<(String, Access)>>, Option<Vec<String>>) {
        let tables = match &analysis.capabilities.as_ref().expect("capabilities").tables {
            CapabilityTables::Named(tables) => Some(tables.iter().map(|(t, a)| (t.clone(), *a)).collect()),
            CapabilityTables::Unknown(_) => None,
        };
        let errors = analysis.errors.as_ref().map(|errors| errors.0.get("SQLITE_CONSTRAINT_NOTNULL").and_then(|fields| fields.get("table")).cloned().unwrap_or_default());
        (tables, errors)
    }

    const ACTIONS: [&str; 5] = ["cascade", "set null", "set default", "restrict", "no action"];

    #[test]
    fn a_write_reaches_what_each_action_writes_and_reads_what_each_check_reads() {
        // A child of `Root` for each pair of actions, and below each a table its delete cascades to.
        let mut schema = "create table Root (id integer primary key, k text unique);".to_string();
        let name = |d: &str, u: &str| format!("c_{}_{}", d.replace(' ', "_"), u.replace(' ', "_"));
        for d in ACTIONS {
            for u in ACTIONS {
                let c = name(d, u);
                schema += &format!("create table {c} (id integer primary key, p integer not null references ROOT (id) on delete {d} on update {u}); create table g_{c} (id integer primary key, q integer references {} on delete cascade);", c.to_uppercase());
            }
        }
        let mut file = File::of(&schema);
        let mut cache = AnswerCache::until_cleared();
        let acting = |action: &str| matches!(action, "cascade" | "set null" | "set default");
        // What a write to Root that may change its key reaches: the children an action writes, and
        // what their keys reach in turn; it reads every child its key's check reads, and each table
        // a table it writes refers to.
        let mut tables = vec![("Root".to_string(), Access::Write)];
        let mut written = vec!["Root".to_string()];
        for d in ACTIONS {
            for u in ACTIONS {
                let c = name(d, u);
                if acting(d) || acting(u) {
                    tables.extend([(c.clone(), Access::Write), (format!("g_{c}"), Access::Write)]);
                    written.extend([c.clone(), format!("g_{c}")]);
                } else {
                    tables.push((c, Access::Read));
                }
            }
        }
        tables.sort();
        written.sort();
        for sql in ["delete from root where id = :id", "update Root set id = :new where id = :id", "insert or replace into root (k) values (:k)", "insert into root (k) values (:k) on conflict (k) do update set id = excluded.id"] {
            assert_eq!(facts(&file.analyze(sql, &mut cache)), (Some(tables.clone()), Some(written.clone())), "{sql}");
        }
        // A plain insert changes no key.
        assert_eq!(facts(&file.analyze("insert into root (k) values (:k)", &mut cache)), (Some(vec![("Root".to_string(), Access::Write)]), Some(vec!["Root".to_string()])));
        // A grandchild's delete reads the child its key refers to.
        let g = format!("g_{}", name("cascade", "cascade"));
        assert_eq!(facts(&file.analyze(&format!("delete from {g}"), &mut cache)), (Some(vec![(name("cascade", "cascade"), Access::Read), (g.clone(), Access::Write)]), Some(vec![g])));
    }

    #[test]
    fn a_write_reached_through_a_cycle_of_keys_or_a_spelling_of_its_own_ends() {
        let mut file = File::of(
            "create table A (id integer primary key, b_id integer references b on delete cascade);
             create table B (id integer primary key, a_id integer references \"a\" on update set null);
             create table \"O'Guest\" (id integer primary key, a_id integer references a on delete cascade);
             create table node (id integer primary key, parent integer references NODE on delete cascade);",
        );
        let mut cache = AnswerCache::until_cleared();
        let tables = |names: &[(&str, Access)]| Some(names.iter().map(|(t, a)| (t.to_string(), *a)).collect::<Vec<_>>());
        let named = |names: &[&str]| Some(names.iter().map(|t| t.to_string()).collect::<Vec<_>>());
        // A cycle: B's delete deletes the rows of A that refer to it, and theirs the rows of O'Guest;
        // a change to A's rows sets B's key to null. Each is named as the schema spells it.
        assert_eq!(facts(&file.analyze("delete from b", &mut cache)), (tables(&[("A", Access::Write), ("B", Access::Write), ("O'Guest", Access::Write)]), named(&["A", "B", "O'Guest"])));
        // A key to its own table.
        assert_eq!(facts(&file.analyze("delete from node where id = :id", &mut cache)), (tables(&[("node", Access::Write)]), named(&["node"])));
        // The table its key refers to is read.
        assert_eq!(facts(&file.analyze("update \"o'guest\" set id = :id", &mut cache)), (tables(&[("A", Access::Read), ("O'Guest", Access::Write)]), named(&["O'Guest"])));
        // SQLite's message names a column of `part.no` as `part.no.g`, which the run time reads as
        // table `part`: nothing is narrowed where a write reaches it.
        let mut dotted = File::of("create table p (id integer primary key); create table \"part.no\" (id integer primary key, p integer references P on delete set default);");
        assert_eq!(facts(&dotted.analyze("delete from p", &mut AnswerCache::until_cleared())), (tables(&[("p", Access::Write), ("part.no", Access::Write)]), None));
    }

    #[test]
    fn a_table_is_named_once_as_the_schema_spells_it() {
        let mut file = File::of(
            "create table \"User\" (id integer primary key);
             create table \"Post\" (id integer primary key, author integer references user on delete cascade, gone integer references Gone);
             create table \"Draft\" (id integer primary key, owner integer references USER);
             create table \"Log\" (id integer primary key, post integer references post on delete cascade);
             create view \"Author\" as select u.id from USER u join post p on p.author = u.id;
             create view \"Feed\" as select * from author;
             create trigger drafted after insert on DRAFT begin delete from \"Log\"; end;",
        );
        let mut cache = AnswerCache::until_cleared();
        let mut tables = |sql: &str| facts(&file.analyze(sql, &mut cache)).0.map(|tables| tables.iter().map(|(t, a)| format!("{t} {a:?}")).collect::<Vec<_>>().join(", "));
        let named = |tables: &str| Some(tables.to_string());
        assert_eq!(tables("delete from uSER where id = :id"), named("Draft Read, Log Write, Post Write, User Write"));
        // A key to a table the schema lacks names none.
        assert_eq!(tables("insert into post (author) values (:author)"), named("Post Write, User Read"));
        assert_eq!(tables("select id from feed"), named("Author Read, Feed Read, Post Read, User Read"));
        assert_eq!(tables("insert into draft (owner) values (:owner)"), None);
    }

    #[test]
    fn a_trigger_a_write_reaches_opens_its_errors_and_its_tables() {
        let mut file = File::of(
            "create table parent (id integer primary key);
             create table child (id integer primary key, p integer references parent on delete cascade, n integer);
             create table other (id integer primary key, p integer references parent);
             create trigger child_gone after delete on CHILD begin update child set n = 1; end;
             create view v as select * from parent;
             create trigger v_moved instead of update on v begin update parent set id = new.id where id = old.id; end;",
        );
        let mut cache = AnswerCache::until_cleared();
        assert_eq!(facts(&file.analyze("delete from parent", &mut cache)), (None, None));
        // An insert sets off no action, so reaches no trigger.
        assert_eq!(facts(&file.analyze("insert into parent (id) values (:id)", &mut cache)), (Some(vec![("parent".to_string(), Access::Write)]), Some(vec!["parent".to_string()])));
        assert_eq!(facts(&file.analyze("delete from other", &mut cache)), (Some(vec![("other".to_string(), Access::Write), ("parent".to_string(), Access::Read)]), Some(vec!["other".to_string()])));
        // A view's INSTEAD OF trigger.
        assert_eq!(facts(&file.analyze("update v set id = :id", &mut cache)), (None, None));
        // A host that cannot say the schema's keys says nothing of what a write reaches.
        file.refused = Some("pragma_foreign_key_list");
        assert_eq!(facts(&file.analyze("delete from other", &mut AnswerCache::until_cleared())), (None, None));
    }

    #[test]
    fn the_keys_are_read_once_and_what_a_write_reaches_is_named_once() {
        // 200 children, each the parent of the next: a write to the first reaches every one.
        let schema: String = (0..200).map(|i| format!("create table t{i} (id integer primary key, p integer{});", if i == 0 { String::new() } else { format!(" references t{} on delete cascade", i - 1) })).collect();
        let mut file = File::of(&schema);
        let keys = |asked: &[String]| asked.iter().filter(|q| q.contains("pragma_foreign_key_list")).count();
        // The analyses run on the engine's thread, whose counter is its own: read it there.
        crate::stack::run(|| {
            GRAPHS.set(0);
            let mut cache = AnswerCache::until_cleared();
            // A SELECT writes nothing: its errors and capabilities ask nothing of the schema.
            let analysis = file.analyze("select id from t0", &mut cache);
            assert_eq!(analysis.errors, Some(reylo_engine_core::errors::Errors::default()));
            assert!(!file.asked.iter().any(|q| q == SCHEMA_QUERY || q.contains("pragma_index_list")), "{:?}", file.asked);
            // A write reads the keys once, for its errors and its capabilities alike, and asks for
            // the names of each table it reaches once, by name.
            file.asked.clear();
            let analysis = file.analyze("delete from t0", &mut cache);
            assert_eq!(facts(&analysis).1.map(|t| t.len()), Some(200));
            assert_eq!(keys(&file.asked), 1, "{:?}", file.asked);
            let names: Vec<&String> = file.asked.iter().filter(|q| q.contains("pragma_index_list")).collect();
            assert_eq!(names.len(), 1);
            assert!(!names[0].contains("recursive") && (0..200).all(|i| names[0].matches(&format!("'t{i}'")).count() == 1), "{}", names[0]);
            // The next write takes the keys the first read, which stay true until the schema
            // changes, and the graph made of them: one for every round and statement.
            file.asked.clear();
            file.analyze("delete from t100", &mut cache);
            assert_eq!(keys(&file.asked), 0, "{:?}", file.asked);
            assert_eq!(GRAPHS.get(), 1);
        });
    }

    #[test]
    fn each_arrival_is_judged_and_only_the_first_is_followed() {
        let row = |values: &[Option<&str>]| values.iter().map(|v| v.map_or(Value::Null, |v| json!(v))).collect::<Vec<Value>>();
        let rows = [
            row(&[Some("key"), Some("Child"), Some("PARENT"), Some("NO ACTION"), Some("CASCADE")]),
            row(&[Some("key"), Some("Child"), Some("Parent"), Some("SET NULL"), Some("RESTRICT")]),
            row(&[Some("key"), Some("Parent"), Some("child"), Some("NO ACTION"), Some("SET DEFAULT")]),
            row(&[Some("key"), Some("Reader"), Some("parent"), Some("RESTRICT"), Some("NO ACTION")]),
            row(&[Some("trigger"), Some("reader"), None, None, None]),
            row(&[Some("table"), Some("Parent"), None, None, None]),
            row(&[Some("table"), Some("Child"), None, None, None]),
            row(&[Some("table"), Some("Reader"), None, None, None]),
        ];
        let keys = Keys::of(&rows);
        // Each key's action is judged, the second to reach the child too, and each table's keys are
        // followed once, which ends the cycle back to the parent.
        let reach = keys.reach(&["Parent".to_string()], true);
        let mut judged: Vec<String> = reach.iter().map(|a| format!("{} {:?}", a.table, a.by)).collect();
        judged.sort();
        assert_eq!(judged, ["Child Deleting", "Child Updating", "Parent Statement", "Parent Updating"]);
        assert_eq!(reach.iter().filter(|a| a.first).map(|a| a.table.as_str()).collect::<Vec<_>>(), ["Parent", "Child"]);
        assert_eq!(keys.reach(&["Parent".to_string()], false), [Arrival { table: "Parent".to_string(), by: By::Statement, first: true }]);
        assert!(keys.triggered("READER") && !keys.triggered("parent"));
    }
}
