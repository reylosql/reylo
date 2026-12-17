//! What running a SQLite statement may do ([`Capabilities`]), an upper bound, read from what SQLite
//! itself resolved the statement to rather than from a walk of its tree: the tables and views it
//! reads, through views too, and the one it writes; the `sqlite_sequence` an AUTOINCREMENT table's
//! insert writes; what each virtual table's module reaches; and a function whose code is the
//! host's, which the engine does not read. From the database's schema it adds the tables a foreign
//! key's action writes, and a trigger's body, which the engine does not read and so may touch any
//! table.

use crate::sqlite_tree::Tree;
use reylo_engine_core::api::{Analysis, Scope};
use crate::host::Host;
use reylo_engine_core::host::Lazy;
use reylo_engine_core::types::{Access, Capabilities, CapabilityTables, StatementKind};
use serde_json::Value;

/// One row `('trigger', table)` for each trigger, and `('key', child, parent, on update, on
/// delete)` for each foreign key.
pub const SCHEMA_QUERY: &str = "select 'trigger', tbl_name, null, null, null from sqlite_schema where type = 'trigger' \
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
    let Ok(rows) = host.query(SCHEMA_QUERY, Vec::new(), Scope::Session)? else {
        unread(&mut capabilities);
        return Some(Some(capabilities));
    };
    let text = |row: &Vec<Value>, k: usize| row.get(k).and_then(Value::as_str).map(str::to_ascii_lowercase);
    let tagged = |tag: &'static str| rows.iter().filter(move |row| row.first().and_then(Value::as_str) == Some(tag));
    let is = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    // An INSERT changes no key a foreign key refers to but as a REPLACE, which deletes the row it
    // conflicts with (`INSERT OR REPLACE`, `REPLACE`, or a key the table declares ON CONFLICT
    // REPLACE, as SQLite parsed it), or an upsert's UPDATE; a delete and an update may, and a key's
    // action may set off another's.
    let insert = analysis.kind == Some(StatementKind::Insert);
    let cascades = !insert || crate::sqlite::may_cascade(analysis, host)?;
    let acts = |action: Option<String>| action.is_some_and(|a| matches!(a.as_str(), "cascade" | "set null" | "set default"));
    // How a table is reached: by the statement, whose own table [`of_statement`] judged, or by a
    // key's action, which deletes its rows (ON DELETE CASCADE) or updates them.
    #[derive(Clone, Copy, PartialEq)]
    enum By {
        Statement,
        Deleting,
        Updating,
    }
    let mut reached: Vec<String> = Vec::new();
    let mut host_tables = None;
    let mut queue: Vec<(String, By)> = written.into_iter().map(|t| (t, By::Statement)).collect();
    while let Some((table, by)) = queue.pop() {
        // A row an action writes runs what its table's schema calls, as the statement's own do,
        // and a table the statement writes may be reached again by an action of another kind.
        if by != By::Statement {
            if host_tables.is_none() {
                host_tables = Some(crate::sqlite::host_tables(host)?);
            }
            if host_tables.iter().flatten().any(|(t, host)| is(t, &table) && host.runs(by == By::Deleting)) {
                unread(&mut capabilities);
                return Some(Some(capabilities));
            }
        }
        if reached.iter().any(|t| is(t, &table)) {
            continue;
        }
        reached.push(table.clone());
        capabilities.touch(table.clone(), Access::Write);
        if tagged("trigger").any(|row| text(row, 1).is_some_and(|t| is(&t, &table))) {
            unread(&mut capabilities);
            return Some(Some(capabilities));
        }
        for row in tagged("key") {
            let (Some(child), Some(parent)) = (text(row, 1), text(row, 2)) else { continue };
            // The check of a key the written table holds reads the table it refers to.
            if is(&child, &table) {
                capabilities.touch(parent.clone(), Access::Read);
            }
            // A change to a key the table holds sets off the key's action in the tables that refer
            // to it, or its check, which reads them.
            if cascades && is(&parent, &table) {
                let (on_update, on_delete) = (text(row, 3), text(row, 4));
                if acts(on_update.clone()) || acts(on_delete.clone()) {
                    let by = if !acts(on_update) && on_delete.as_deref() == Some("cascade") { By::Deleting } else { By::Updating };
                    queue.push((child.clone(), by));
                } else {
                    capabilities.touch(child.clone(), Access::Read);
                }
            }
        }
    }
    Some(Some(capabilities))
}

/// Code the engine does not read, which may touch any table, change what the database defines or
/// the connection, and reach past it.
fn unread(capabilities: &mut Capabilities) {
    capabilities.unknown_tables();
    capabilities.ddl = true;
    capabilities.session = true;
    capabilities.external = true;
}
