//! What running a MySQL statement may do ([`Capabilities`]), an upper bound: the tables it reaches,
//! through views and foreign keys' actions as its errors are read ([`crate::errors`]), whichever
//! schema each is in, and what its kind and the server's functions it calls do beyond their rows,
//! itself and through the views it reads. A trigger or a stored function, whose code the engine
//! does not read, may touch any table, and a statement that sets one off has its tables unknown.

use crate::host::Host;
use reylo_engine_core::api::{Analysis, Scope};
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::host::Lazy;
use reylo_engine_core::lex;
use reylo_engine_core::types::{Access, Capabilities, StatementKind};
use serde_json::Value;

/// One row `(name, access)` for each table the catalog's walk ([`crate::errors::WALK_QUERY`],
/// written at `{walk}`) reaches, qualified by its own schema, with the most the statement may do to
/// its rows (2 writes, 1 locks, 0 reads). A write writes what `w` reaches; it locks the rows a
/// foreign key checks, in the table the key refers to and, where `{cascades}`, in the tables that
/// refer to it. A read reads what `r` reaches.
pub(crate) const TABLES_QUERY: &str = "{walk}, \
    reached(s, t, access) as ( \
      select s, t, 2 from w \
      union all select c.unique_constraint_schema, c.referenced_table_name, 1 from fk c join w on c.constraint_schema = w.s and c.table_name = w.t \
      union all select c.constraint_schema, c.table_name, 1 from fk c join w on c.unique_constraint_schema = w.s and c.referenced_table_name = w.t where {cascades} \
      union all select s, t, 0 from r) \
    select cast(concat(s, '.', t) as char), max(access) from reached group by s, t";

/// What the statement may do, or `None` where the engine says nothing: a statement it could not
/// analyze. A command's the analysis read off its tree ([`command`]).
pub fn capabilities(analysis: &Analysis, host: &Host) -> Lazy<Option<Capabilities>> {
    if !analysis.diagnostics.is_empty() {
        return Some(None);
    }
    // A table named by its schema, which the catalog's walk does not start from.
    if analysis.capabilities.as_ref().is_some_and(Capabilities::tables_unknown) {
        return Some(analysis.capabilities.clone());
    }
    match analysis.kind {
        Some(StatementKind::Select | StatementKind::Insert | StatementKind::Update | StatementKind::Delete) => {
            let mut capabilities = Capabilities::default();
            reached(analysis, host, &mut capabilities)?;
            Some(Some(capabilities))
        }
        _ => Some(analysis.capabilities.clone()),
    }
}

/// What a query or a write reaches.
fn reached(analysis: &Analysis, host: &Host, capabilities: &mut Capabilities) -> Lazy<()> {
    // A trigger, a stored function or a loadable one runs, itself or through a view, which the
    // errors' reading found, or the statement names a table of another database, which it does not
    // read, or the engine could not read what the statement or a view it reads does.
    let (Some(tables), Some(does)) = (analysis.tables.as_ref().filter(|_| analysis.errors.is_some()), &analysis.does) else {
        unread(capabilities);
        return Some(());
    };
    if tables.read.iter().chain(&tables.write).any(|t| t.contains('.') || crate::errors::unwritable(t)) {
        unread(capabilities);
        return Some(());
    }
    let cascades = !tables.write.is_empty() && does.cascades;
    let query = crate::errors::walked(TABLES_QUERY, &tables.write, &tables.read, cascades);
    let Ok(rows) = host.query(&query, Vec::new(), Scope::Statement)? else {
        unread(capabilities);
        return Some(());
    };
    // A locking read (`FOR UPDATE`, `FOR SHARE`, `LOCK IN SHARE MODE`) locks the rows it reads, and
    // so does a write under REPEATABLE READ, InnoDB's default, of the rows its SELECT or subquery reads.
    let locks = analysis.kind != Some(StatementKind::Select) || does.locks;
    for row in &rows {
        let Some(name) = row.first().and_then(Value::as_str) else { continue };
        let access = match row.get(1).and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok())) {
            Some(2) => Access::Write,
            Some(1) => Access::Readlock,
            _ if locks => Access::Readlock,
            _ => Access::Read,
        };
        capabilities.touch(name, access);
    }
    // A variable it sets, a named lock; a file it writes or reads, a setting of the server's: its
    // own calls' and its views' ([`crate::errors::through_views`]).
    capabilities.session = does.session;
    capabilities.external = does.external;
    Some(())
}

/// What a statement that is no query or write does: what its kind of statement does, by its first
/// keywords and, where one keyword starts several kinds, the grammar's reading of it, together with
/// what its tree calls and reads as a query's would ([`crate::does`]). A form the grammar does not
/// read, or a call of code the engine does not read, may do anything.
pub(crate) fn command(sql: &str, opts: syntax::mysql::Options) -> Capabilities {
    let mut capabilities = Capabilities::default();
    let lexed = lex::lex(sql, Dialect::Mysql).ok();
    let word = lexed.as_ref().map(|l| lex::first_word(sql, l, Dialect::Mysql)).unwrap_or_default();
    match word.as_str() {
        "start" if crate::does::begins_transaction(sql, opts) => capabilities.transaction = true,
        // START REPLICA and START GROUP_REPLICATION start the server's replication, which writes
        // any table, and commit the open transaction, as every replication statement does.
        "start" => {
            capabilities.unknown_tables();
            capabilities.transaction = true;
            capabilities.external = true;
        }
        "begin" | "commit" | "rollback" | "savepoint" | "release" | "xa" => capabilities.transaction = true,
        // Each target with every flag it implies; a form the engine does not read, or a value
        // worked out by a subquery or a call of code it does not read, runs what it does not read.
        "set" => match crate::does::set_command(sql, opts) {
            Some(set) => capabilities = set,
            None => {
                unread(&mut capabilities);
                capabilities.transaction = true;
            }
        },
        "use" | "prepare" | "deallocate" => capabilities.session = true,
        // What the server shows of its catalog and state, a plan, and the values DO works out: no
        // table's rows of their own, only what their tree reads and calls (below), which the
        // optimizer may evaluate for a plan too. With ANALYZE, a plan's statement runs.
        "show" | "help" | "do" => {}
        "explain" | "describe" | "desc" if !crate::does::explain_runs(sql, opts) => {}
        // LOCK TABLES commits the open transaction, and the session holds the locks.
        "lock" | "unlock" => {
            capabilities.unknown_tables();
            capabilities.transaction = true;
            capabilities.session = true;
        }
        // DDL commits the open transaction, and may rewrite a table's rows; a plugin or a component
        // is code loaded into the server, which may do anything there.
        "create" | "alter" | "drop" | "rename" | "truncate" | "grant" | "revoke" | "analyze" | "optimize" | "repair" | "check" | "checksum" | "install" | "uninstall" => {
            capabilities.ddl = true;
            capabilities.transaction = true;
            capabilities.unknown_tables();
            // A temporary table is the session's.
            capabilities.session = crate::does::temporary(sql, opts);
            capabilities.external = matches!(word.as_str(), "install" | "uninstall");
        }
        // FLUSH and RESET commit the open transaction too; FLUSH TABLES … WITH READ LOCK leaves the
        // session holding a lock on the tables it names, or every table.
        "flush" | "reset" => {
            capabilities.external = true;
            capabilities.transaction = true;
            if word == "flush" && crate::does::flush_locks(sql, opts) {
                capabilities.unknown_tables();
                capabilities.session = true;
            }
        }
        // CHANGE REPLICATION SOURCE and CHANGE REPLICATION FILTER commit the open transaction.
        "change" => {
            capabilities.external = true;
            capabilities.transaction = true;
        }
        "kill" | "shutdown" | "restart" | "purge" => capabilities.external = true,
        // BINLOG replays the row events it is given, and CLONE replaces the data, into any table.
        "binlog" | "clone" => {
            capabilities.unknown_tables();
            capabilities.external = true;
        }
        // A procedure, a prepared statement, LOAD DATA and EXPLAIN ANALYZE run what the engine does not read; a procedure may commit.
        _ => {
            unread(&mut capabilities);
            capabilities.transaction = true;
            if word == "load" {
                capabilities.external = true;
            }
        }
    }
    // What its tree does beside what its kind does: a variable it sets or a named lock it takes, a
    // file it reads or a setting of the server's it reads, as a query's calls do; a subquery reads
    // tables a command's capabilities do not name. A CREATE TABLE … SELECT runs its query, and a
    // plan evaluates some of its statement's. A table it reads from may be a view, which runs what
    // its definition calls, and which a command's reading does not look into.
    match crate::does::read(sql, opts) {
        Some(read) if read.unlisted.is_empty() && !read.from => {
            capabilities.session |= read.session;
            capabilities.external |= read.external;
            if read.subquery {
                capabilities.unknown_tables();
            }
        }
        _ => unread(&mut capabilities),
    }
    capabilities
}

/// What a statement that reads a table named by its schema may do, as far as the engine says: any
/// table, since the catalog's walk starts from the session's database.
pub fn by_schema() -> Capabilities {
    let mut capabilities = Capabilities::default();
    unread(&mut capabilities);
    capabilities
}

/// Code the engine does not read, which may touch any table, change what the database defines or
/// the session, and reach past it.
fn unread(capabilities: &mut Capabilities) {
    capabilities.unknown_tables();
    capabilities.ddl = true;
    capabilities.session = true;
    capabilities.external = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(sql: &str) -> (bool, bool, bool, bool, bool) {
        let c = command(sql, syntax::mysql::Options::default());
        (c.tables_unknown(), c.ddl, c.transaction, c.session, c.external)
    }

    #[test]
    fn the_tables_a_statement_reaches_are_joined_by_their_schema_and_their_name() {
        let query = crate::errors::walked(TABLES_QUERY, &["users".to_string()], &[], true);
        assert_eq!(crate::errors::joined_by_name_alone(&query), Vec::<String>::new());
        assert!(!query.contains("concat(database()") && !query.contains("{"));
    }

    #[test]
    fn a_commands_flags_are_its_kinds_and_its_trees() {
        // (tables unknown, ddl, transaction, session, external)
        // A query a DDL runs calls what a query's calls do.
        assert_eq!(flags("create table t as select get_lock('jobs', 0) as l"), (true, true, true, true, false));
        assert_eq!(flags("create table t as select load_file('/etc/hosts') as f"), (true, true, true, false, true));
        assert_eq!(flags("create table t as select 1 as a"), (true, true, true, false, false));
        assert_eq!(flags("create temporary table t (a int)"), (true, true, true, true, false));
        // A query that reads a table may read a view, whose calls the reading doesn't see.
        assert_eq!(flags("create table t2 as select id from t"), (true, true, true, true, true));
        // A plugin is code loaded into the server.
        assert_eq!(flags("install plugin p soname 'p.so'"), (true, true, true, false, true));
        assert_eq!(flags("uninstall plugin p"), (true, true, true, false, true));
        // START begins a transaction, or starts replication, which writes any table.
        assert_eq!(flags("start transaction"), (false, false, true, false, false));
        let (tables, _, transaction, _, external) = flags("start replica sql_thread");
        assert!(tables && transaction && external);
        // FLUSH … WITH READ LOCK leaves the session holding the lock.
        assert_eq!(flags("flush tables t with read lock"), (true, false, true, true, true));
        assert_eq!(flags("flush tables with read lock"), (true, false, true, true, true));
        assert_eq!(flags("flush tables t for export"), (true, false, true, true, true));
        assert_eq!(flags("flush privileges"), (false, false, true, false, true));
        // BINLOG replays row events into any table.
        assert_eq!(flags("binlog 'AAAA'"), (true, false, false, false, true));
        // Replication statements commit the open transaction.
        let (_, _, transaction, _, external) = flags("change replication source to source_host = 'x'");
        assert!(transaction && external);
        // DO works out its values: what it calls, and what a subquery reads.
        assert_eq!(flags("do sleep(0)"), (false, false, false, false, false));
        assert_eq!(flags("do get_lock('jobs', 0)"), (false, false, false, true, false));
        assert_eq!(flags("do (select 1)"), (true, false, false, false, false));
        assert_eq!(flags("do (select max(id) from t)"), (true, true, false, true, true));
        assert_eq!(flags("do app.f()"), (true, true, false, true, true));
        // A plan may evaluate a subquery, and what a view it reads calls.
        assert_eq!(flags("explain select get_lock('jobs', 0) in (select 1)"), (true, false, false, true, false));
        assert_eq!(flags("explain select id from t"), (true, true, false, true, true));
        assert_eq!(flags("show tables where get_lock('tables', 0)"), (false, false, false, true, false));
    }
}
