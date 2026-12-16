//! What running a ClickHouse statement may do ([`Capabilities`]), an upper bound read off the
//! server's own tree of it and the server's own catalog. A statement is read-only where it does
//! nothing but read tables ([`reads_only`]): ClickHouse runs code a statement calls as it reads,
//! so a SELECT may write, run a command or reach past the database as surely as a write does.
//!
//! The tree is the one the server resolves the statement to (`EXPLAIN QUERY TREE`): each function
//! it calls, each table it reads and each table function, those of its subqueries and of what the
//! server folded into a constant included ([`crate::tree::reached`]). Each is what the server says
//! it is:
//!
//! - A function, by `system.functions`. One of the server's own, or a SQL function, whose body
//!   the tree holds in its place, runs nothing of a user's. Any other, an executable or a
//!   WebAssembly function, runs code the engine does not read, which may do anything. Of the
//!   server's own, those of the category `AI` call a model's provider and [`EXTERNAL`] lists the
//!   rest that reach past the database. A dictionary function reads the dictionary its first
//!   argument names, and `joinGet` the Join table.
//! - A table, by its engine. One that keeps its rows in ClickHouse ([`keeps`]), or passes on
//!   those other tables of ClickHouse's keep ([`passes`]), is read; a view is read as its query
//!   is, which is read in turn; an `Executable` table runs a command; any other reads past
//!   ClickHouse: a URL, a file, another database, a queue it consumes.
//! - A table function, by `system.table_functions`, whose `allow_readonly` is the server's word
//!   that it modifies nothing and reaches no host a statement names. Of those, [`NAMED`] read
//!   no table the tree does not name, [`UNNAMED`] read tables it does not, and any other, as
//!   `eval`, which runs a query a text holds, is unread. `executable` runs a command, and any
//!   other reaches past ClickHouse.
//!
//! A write writes the table it names, and the SELECT it is checked as is read as a statement is
//! ([`of_write`]). It also runs its table's defaults, read the same way, and an INSERT the
//! materialized views its table feeds, code it does not show. Whatever the tree or the catalog
//! leaves unread is code the engine does not read ([`unread`]).
//!
//! The server writes a name in its tree as it is, a line break included, so what a name holds
//! may read as a node of its own, or as the server's field of another node. No tree is read of a
//! text whose names hold a line break, or an escape that may stand for one ([`unreadable_name`]):
//! what it runs is unread. A write with such a name is refused, since nothing else reads its
//! values either.
//!
//! A filter the statement's or the session's settings give every result row
//! (`additional_result_filter`) is SQL the tree writes as text, which may call anything: what it
//! runs is unread.
//!
//! What a table or a dictionary is made over is taken as ClickHouse's own: the tables one passes
//! on the rows of, the source a dictionary reads, whether the server loads it ahead or, for a
//! direct or cache layout, on a call, and the default it computes as a read where a column was
//! added after a part's rows were written. Each is made by whoever made the table or the
//! dictionary, which no statement shows. A
//! default that writes, as `generateSerialID` does, gives such a column another value on each
//! read, so it is of use only to the rows an INSERT writes, and a table whose ids come from one
//! is read as any other.

use crate::host::{as_str, Host, Lazy};
use reylo_engine_core::dialect::Dialect;
use reylo_engine_core::lex::{self, Lexed};
use crate::tree::{self, Reached};
use reylo_engine_core::api::Scope;
use reylo_engine_core::types::{Access, Capabilities, CapabilityTables};
use serde_json::Value;
use std::collections::BTreeSet;

/// What a statement's tree is asked with again where the server left a scalar subquery out of it,
/// as it does for a large value, writing a call of `__getScalar` in its place: each written as
/// its query. A tree is asked without it first, as the analysis asks it, since a session with
/// `readonly = 1` may change no setting.
pub const SETTINGS: &str = "\nSETTINGS enable_scalar_subquery_optimization = 0";

/// How many views deep the engine reads a view's query: one nested deeper is unread.
const DEPTH: usize = 8;

/// The server's own functions that reach past the database: `generateSerialID` advances a
/// counter it keeps in Keeper on each call, and `file` reads a file of the server's.
const EXTERNAL: &[&str] = &["generateSerialID", "file"];

/// The functions the server's grammar writes for a syntax of its own, which `system.functions` does
/// not list: `EXISTS (…)`, whose query the tree holds under it.
const OWN_SYNTAX: &[&str] = &["exists"];

/// The functions that read the Join table their first argument names.
const JOINS: &[&str] = &["joinGet", "joinGetOrNull"];

/// The table functions a read-only user may call (`allow_readonly`) that read no table: each
/// makes its rows of its arguments. `view` is none of them: the tree holds its query unread.
const NAMED: &[&str] = &["numbers", "numbers_mt", "primes", "values", "SQLStandardValues", "null", "generateRandom", "generate_series", "generateSeries", "input", "fuzzJSON", "fuzzQuery"];

/// The table functions a read-only user may call that read tables of ClickHouse's their
/// arguments name, which the tree does not.
const UNNAMED: &[&str] = &["merge", "cluster", "clusterAllReplicas"];

/// Whether a table of `engine` keeps its own rows in ClickHouse, or makes or drops them, so that
/// neither reading it nor writing it reaches another table or past the database.
fn keeps(engine: &str) -> bool {
    engine.ends_with("MergeTree") || matches!(engine, "Memory" | "Log" | "TinyLog" | "StripeLog" | "Set" | "Join" | "Null" | "EmbeddedRocksDB" | "KeeperMap" | "GenerateRandom")
}

/// Whether a table of `engine` passes on the rows other tables of ClickHouse's keep: reading it
/// reads those, and writing it writes them, and whatever they feed.
fn passes(engine: &str) -> bool {
    matches!(engine, "Distributed" | "Merge" | "Buffer" | "MaterializedView" | "Alias" | "Dictionary" | "TimeSeries")
}

/// Whether running a statement that may do `capabilities` reads tables and does nothing else:
/// each table it names only read, and nothing beside. The tables are unknown, with nothing
/// beside, only where it reads tables the tree does not name, as `merge()` does: whatever may
/// write names the table it writes, or is code the engine does not read ([`unread`]).
pub fn reads_only(capabilities: &Capabilities) -> bool {
    let tables = match &capabilities.tables {
        CapabilityTables::Named(tables) => tables.values().all(|access| *access == Access::Read),
        CapabilityTables::Unknown(_) => true,
    };
    tables && !capabilities.ddl && !capabilities.transaction && !capabilities.session && !capabilities.external
}

/// Code the engine does not read, which may touch any table, change what the database defines or
/// the session, and reach past it.
fn unread(capabilities: &mut Capabilities) {
    capabilities.unknown_tables();
    capabilities.ddl = true;
    capabilities.session = true;
    capabilities.external = true;
}

/// A table's name as ClickHouse writes it: its database's name and its own, each in backquotes
/// where it is no plain name, as `` app.`order lines` ``. A dictionary of the server's
/// configuration has no database.
pub fn table_name(database: &str, table: &str) -> String {
    let part = |name: &str| {
        let plain = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if plain {
            name.to_string()
        } else {
            format!("`{}`", name.replace('\\', "\\\\").replace('`', "\\`"))
        }
    };
    if database.is_empty() {
        part(table)
    } else {
        format!("{}.{}", part(database), part(table))
    }
}

/// What a write writes to.
pub enum Target {
    /// A table.
    Table(Written),
    /// A table function, whose rows go where its arguments say.
    Function,
    /// A table the server's parse does not name.
    Unnamed,
}

/// A table a write writes.
pub struct Written {
    /// Its database's name, where the statement gives one: else the current database's.
    pub database: Option<String>,
    pub table: String,
    /// Whether writing it runs its columns' defaults, as an INSERT and an UPDATE do.
    pub defaults: bool,
    /// Whether writing it feeds the materialized views on it, as an INSERT does.
    pub feeds: bool,
}

/// What the statement whose SELECT's text, as the server is asked it, is `text` may do, where its
/// own settings or the session's give every result row a filter (`filtered`) too.
pub fn of_select(text: &str, filtered: bool, host: &Host) -> Lazy<Capabilities> {
    let mut capabilities = reach(vec![text.to_string()], None, host)?;
    if filtered {
        unread(&mut capabilities);
    }
    Some(capabilities)
}

/// What a write may do: write its target, and what `selects`, the SELECTs it is checked as, read
/// and call. A write with no such SELECT runs code the engine cannot see, in its values.
pub fn of_write(selects: Option<Vec<String>>, target: Option<Target>, host: &Host) -> Lazy<Capabilities> {
    match (selects, target) {
        (Some(selects), Some(Target::Table(written))) => reach(selects, Some(written), host),
        (Some(selects), Some(Target::Function)) => {
            let mut capabilities = reach(selects, None, host)?;
            capabilities.unknown_tables();
            capabilities.external = true;
            Some(capabilities)
        }
        _ => {
            let mut capabilities = Capabilities::default();
            unread(&mut capabilities);
            Some(capabilities)
        }
    }
}

/// The first name a text writes in quotes (`` `…` ``, `"…"` or `“…”`) that holds a control
/// character, or an escape but a backslash's or a quote's, which may stand for a line break:
/// where it starts and ends.
pub fn unreadable_name(text: &str, lexed: &Lexed) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let unread = |&&(start, end): &&(usize, usize)| {
        let quoted = matches!(b.get(start), Some(b'`' | b'"')) || b.get(start..start + 3) == Some("“".as_bytes());
        if !quoted || end > b.len() {
            return false;
        }
        let mut i = start + 1;
        while i + 1 < end {
            match b[i] {
                c if c < b' ' => return true,
                b'\\' if !matches!(b[i + 1], b'\\' | b'`' | b'"' | b'\'') => return true,
                b'\\' => i += 2,
                _ => i += 1,
            }
        }
        false
    };
    lexed.opaque.iter().find(unread).copied()
}

/// Whether the tree of `text` may be read: it lexes, and holds no name [`unreadable_name`] finds.
fn readable(text: &str) -> bool {
    lex::lex(text, Dialect::Clickhouse).is_ok_and(|lexed| unreadable_name(text, &lexed).is_none())
}

/// What the catalog says of what the type check may set running as it describes a statement
/// ([`runs_while_checked`]): the functions that run code of a user's or call a model's provider,
/// with `generateSerialID`, and the names that stand for them; each SQL function, with its
/// definition; each table that runs a command, and each view, with its query; and the current
/// database.
const RUNS: &str = "SELECT 'function', name, toString(case_insensitive), toString(origin), categories FROM system.functions WHERE origin NOT IN ('System', 'SQLUserDefined') OR categories = 'AI' OR name = 'generateSerialID' OR alias_to IN (SELECT name FROM system.functions WHERE categories = 'AI')
UNION ALL SELECT 'sql', name, '', '', create_query FROM system.functions WHERE origin = 'SQLUserDefined'
UNION ALL SELECT 'table', database, name, engine, as_select FROM system.tables WHERE engine IN ('Executable', 'ExecutablePool', 'View')
UNION ALL SELECT 'database', currentDatabase(), '', '', ''";

/// Whether the type check would set code running past the server as it describes the statements
/// `statements` (a SELECT, or what a write is checked as), and if so why. ClickHouse computes a call
/// whose arguments hold no column as it reads a statement, and runs a subquery it reads as a value
/// then too, and the type check describes a statement several times, so a call in either place
/// would run each time: one to an executable or a WebAssembly function, a command of the server's,
/// or to an AI function, a call to a model's provider, and `generateSerialID` in such a subquery,
/// which advances its counter. ClickHouse runs an `Executable` table's command, and the
/// `executable()` function's, as it describes a statement that reads one. A view is read for the
/// same by its query, and a SQL function by its definition. The question is asked of the parse
/// (`EXPLAIN QUERY TREE run_passes = 0`), which the server builds and runs nothing for, before
/// anything is described.
pub fn runs_while_checked(statements: &[String], host: &Host) -> Lazy<Option<String>> {
    let catalog = host.query(RUNS, Vec::new(), Scope::Statement);
    let parsed = |text: &String| host.query(&format!("{}{text}", crate::clickhouse::PARSED), Vec::new(), Scope::Statement);
    let first: Vec<_> = statements.iter().map(parsed).collect();
    let Ok(rows) = catalog? else { return Some(None) };
    let rows: Vec<Vec<&str>> = rows.iter().map(|row| texts(row)).collect();
    let current = rows.iter().find(|row| row.first() == Some(&"database")).and_then(|row| row.get(1).copied()).unwrap_or_default();
    let lower = |name: &str| name.to_lowercase();
    // The functions whose calls run past the server, by kind, each also by its names in any case
    // where the server reads it so.
    let mut commands: Vec<(String, bool, &str)> = Vec::new();
    for row in rows.iter().filter(|row| row.first() == Some(&"function") && row.len() == 5) {
        let what = if row[1] == "generateSerialID" {
            "serial"
        } else if row[3] == "System" {
            "provider"
        } else {
            "command"
        };
        commands.push((row[1].to_string(), row[2] == "1", what));
    }
    // A SQL function whose definition names one of them, or another such SQL function, is read as it.
    let sql: Vec<(&str, String)> = rows.iter().filter(|row| row.first() == Some(&"sql") && row.len() == 5).map(|row| (row[1], lower(row[4]))).collect();
    loop {
        let known: Vec<(String, &str)> = commands.iter().map(|(name, _, what)| (lower(name), *what)).collect();
        let more: Vec<(String, bool, &str)> = sql
            .iter()
            .filter(|(name, _)| !commands.iter().any(|(known, ..)| known == name))
            .filter_map(|(name, definition)| {
                let named: Vec<&str> = known.iter().filter(|(known, _)| definition.contains(known.as_str())).map(|(_, what)| *what).collect();
                let what = ["command", "provider", "serial"].into_iter().find(|what| named.contains(what))?;
                Some((name.to_string(), false, what))
            })
            .collect();
        if more.is_empty() {
            break;
        }
        commands.extend(more);
    }
    let kind_of = |name: &str| commands.iter().find(|(known, insensitive, _)| known == name || (*insensitive && lower(known) == lower(name))).map(|(_, _, what)| *what);
    let tables: Vec<(&str, &str, &str, &str)> = rows.iter().filter(|row| row.first() == Some(&"table") && row.len() == 5).map(|row| (row[1], row[2], row[3], row[4])).collect();
    let run = |name: &str, what: &str| match what {
        "command" => format!("the command the server runs for {name}"),
        "provider" => format!("a call of {name} to the model's provider"),
        _ => format!("{name}, which advances its counter"),
    };
    let mut views: BTreeSet<String> = BTreeSet::new();
    let mut answers = first;
    for depth in 0..DEPTH {
        let mut next: Vec<String> = Vec::new();
        for answer in std::mem::take(&mut answers) {
            // A statement the server cannot parse is described by nothing, and a view's query
            // that does not parse alone, as a parameterized view's, is left to the run.
            let Ok(found) = answer? else { continue };
            let lines = crate::clickhouse::node_lines(&found);
            let (calls, named) = tree::written_calls(&lines);
            // A name that writes a call's name where no call stands may part a call's line from
            // what tells where it stands.
            let placed: Vec<&str> = calls.iter().flatten().map(|call| call.name.as_str()).collect();
            if let Some(name) = named.iter().find(|name| kind_of(name).is_some() && !placed.contains(&name.as_str())) {
                return Some(Some(format!("The type check cannot tell where this statement calls {name}, since a name in it holds a line break, and checking a call of {name} may run it: write the name without the line break.")));
            }
            for call in calls.iter().flatten() {
                let Some(what) = kind_of(&call.name) else { continue };
                if call.in_subquery {
                    return Some(Some(format!("ClickHouse runs a subquery that gives a value as it reads the statement, and the type check reads the statement several times, so checking it would run {} each time. Call {} outside the subquery, in the statement's own SELECT.", run(&call.name, what), call.name)));
                }
                if call.constant && what != "serial" {
                    return Some(Some(format!("ClickHouse computes {name}(…) as it reads the statement, since no column is among its arguments, and the type check reads the statement several times, so checking it would run {} each time. Wrap an argument in materialize(…), ClickHouse's own function that turns a constant into a full column, so that the server leaves the call to the run: {name}(materialize(…)).", run(&call.name, what), name = call.name)));
                }
            }
            for name in tree::tables(&lines) {
                let matched: Vec<&(&str, &str, &str, &str)> = tables.iter().filter(|(database, table, ..)| name == format!("{database}.{table}") || (*database == current && name == *table)).collect();
                if matched.is_empty() && name == "executable" {
                    return Some(Some("ClickHouse runs the command of executable(…) as it describes a statement that reads it, and the type check describes the statement several times, so checking it would run the command each time. Reylo types no statement that reads executable(…).".to_string()));
                }
                for (database, table, engine, query) in matched {
                    match *engine {
                        "View" => {
                            if views.insert(format!("{database}.{table}")) && !query.is_empty() {
                                next.push(query.to_string());
                            }
                        }
                        _ => return Some(Some(format!("ClickHouse runs the command of the {engine} table {name} as it describes a statement that reads it, and the type check describes the statement several times, so checking it would run the command each time. Reylo types no statement that reads an {engine} table."))),
                    }
                }
            }
        }
        if next.is_empty() {
            return Some(None);
        }
        // Views nested deeper than the engine reads are left to the run, as the verdict leaves them unread.
        if depth + 1 == DEPTH {
            return Some(None);
        }
        answers = next.iter().map(parsed).collect();
    }
    Some(None)
}

/// A text in quotes, as a literal of a query of the engine's own.
fn literal(text: &str) -> String {
    crate::types::quoted(text)
}

/// `IN (…)` of the literals of `names`.
fn listed<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    names.into_iter().map(|name| literal(name)).collect::<Vec<_>>().join(", ")
}

/// The question of the catalog about what one round of trees reached, and a write's table: rows
/// `(kind, …)` of five more texts each. `None` where there is nothing to ask.
fn catalog(reached: &Reached, named: &BTreeSet<String>, written: Option<&Written>) -> Option<String> {
    let functions: BTreeSet<&String> = reached.calls.iter().map(|(name, _)| name).filter(|name| !OWN_SYNTAX.contains(&name.as_str())).collect();
    // A name with what the server writes of FINAL after it is asked by both readings ([`reach`]).
    let bare: Vec<String> = reached.tables.iter().filter_map(|name| name.rsplit_once(", final: ").map(|(bare, _)| bare.to_string())).collect();
    let tables: BTreeSet<&String> = reached.tables.iter().chain(named).chain(&bare).collect();
    let functions_of_tables: BTreeSet<&String> = reached.table_functions.iter().collect();
    let mut parts = Vec::new();
    if !functions.is_empty() {
        parts.push(format!("SELECT 'function', name, toString(origin), categories, '', '' FROM system.functions WHERE name IN ({})", listed(functions)));
    }
    // A name a call writes with no database's is the current database's, as the server reads it.
    let table = |kind: &str, condition: String| format!("SELECT '{kind}', database, name, engine, as_select, toString(length(dependencies_table)) FROM system.tables WHERE {condition}");
    if !tables.is_empty() {
        parts.push(table("table", format!("concat(database, '.', name) IN ({0}) OR (database = currentDatabase() AND name IN ({0}))", listed(tables.iter().copied()))));
    }
    if let Some(written) = written {
        let database = written.database.as_deref().map_or_else(|| "currentDatabase()".to_string(), literal);
        parts.push(table("written", format!("database = {database} AND name = {}", literal(&written.table))));
        if written.defaults {
            parts.push(format!("SELECT 'default', database, table, name, default_kind, default_expression FROM system.columns WHERE database = {database} AND table = {} AND default_kind IN ('DEFAULT', 'MATERIALIZED', 'EPHEMERAL') AND default_expression <> ''", literal(&written.table)));
        }
    }
    if !functions_of_tables.is_empty() {
        parts.push(format!("SELECT 'table function', name, toString(allow_readonly), '', '', '' FROM system.table_functions WHERE name IN ({})", listed(functions_of_tables)));
    }
    (!parts.is_empty()).then(|| parts.join("\nUNION ALL "))
}

/// The question of the catalog about the dictionaries calls name, a dictionary of the server's
/// configuration among them, which has no database: asked apart, since an account reads
/// `system.dictionaries` only by a grant of its own.
fn dictionaries(names: &BTreeSet<String>) -> String {
    format!("SELECT database, name FROM system.dictionaries WHERE concat(database, '.', name) IN ({0}) OR (database IN (currentDatabase(), '') AND name IN ({0}))", listed(names))
}

/// The texts of a row.
fn texts(row: &[Value]) -> Vec<&str> {
    row.iter().map(|value| as_str(value).unwrap_or_default()).collect()
}

/// What the statement whose SELECTs are `trees` may do, beside writing `written`, a table by its
/// database (none: the current), its name, whether its defaults run and whether it feeds its
/// views. Each round reads the trees of what is yet unread, then asks the catalog what they
/// reached: a view's query is read in the round after, and so are the defaults of a table written.
fn reach(trees: Vec<String>, mut written: Option<Written>, host: &Host) -> Lazy<Capabilities> {
    // Each text with whether it is asked with [`SETTINGS`].
    let mut trees: Vec<(String, bool)> = trees.into_iter().map(|text| (text, false)).collect();
    let mut capabilities = Capabilities::default();
    let mut views: BTreeSet<String> = BTreeSet::new();
    // The tables and dictionaries a call names, to be asked of the catalog with the next round's.
    let mut named: BTreeSet<String> = BTreeSet::new();
    let mut dictionary_names: BTreeSet<String> = BTreeSet::new();
    for _ in 0..DEPTH {
        if trees.is_empty() && written.is_none() && named.is_empty() && dictionary_names.is_empty() {
            return Some(capabilities);
        }
        // A text whose names may read as the tree's own lines is asked nothing.
        if trees.iter().any(|(text, _)| !readable(text)) {
            unread(&mut capabilities);
            trees.retain(|(text, _)| readable(text));
        }
        let answers: Vec<_> = trees.iter().map(|(text, set)| host.query(&format!("{}{text}{}", crate::clickhouse::TREE, if *set { SETTINGS } else { "" }), Vec::new(), Scope::Statement)).collect();
        let mut reached = Reached::default();
        let mut again = Vec::new();
        for ((text, set), answer) in std::mem::take(&mut trees).into_iter().zip(answers) {
            match answer?.ok().and_then(|rows| tree::reached(&crate::clickhouse::node_lines(&rows))) {
                // Read whole, with each scalar subquery's query, in the next round.
                Some(more) if more.hidden && !set => again.push((text, true)),
                Some(more) if !more.hidden => {
                    reached.calls.extend(more.calls);
                    reached.tables.extend(more.tables);
                    reached.table_functions.extend(more.table_functions);
                }
                _ => unread(&mut capabilities),
            }
        }
        trees = again;
        // The dictionaries the calls of this round name are asked in the next, with what the
        // catalog says the calls are.
        let asked_dictionaries = std::mem::take(&mut dictionary_names);
        let rows = catalog(&reached, &named, written.as_ref()).map(|sql| host.query(&sql, Vec::new(), Scope::Statement));
        let found = (!asked_dictionaries.is_empty()).then(|| host.query(&dictionaries(&asked_dictionaries), Vec::new(), Scope::Statement));
        let rows = match rows {
            Some(rows) => rows?,
            None => Ok(Vec::new()),
        };
        let found = match found {
            Some(found) => Some(found?),
            None => None,
        };
        let Ok(rows) = rows else {
            unread(&mut capabilities);
            return Some(capabilities);
        };
        let rows: Vec<Vec<&str>> = rows.iter().map(|row| texts(row)).collect();
        // The dictionaries the last round's calls named.
        if !asked_dictionaries.is_empty() {
            let found: Vec<(String, String)> = found.and_then(Result::ok).unwrap_or_default().iter().map(|row| texts(row)).filter_map(|row| Some((row.first()?.to_string(), row.get(1)?.to_string()))).collect();
            for name in &asked_dictionaries {
                let matched: Vec<&(String, String)> = found.iter().filter(|(database, dictionary)| *name == format!("{database}.{dictionary}") || *dictionary == *name).collect();
                if matched.is_empty() {
                    capabilities.unknown_tables();
                }
                for (database, dictionary) in matched {
                    capabilities.touch(table_name(database, dictionary), Access::Read);
                }
            }
        }
        let table_rows = |kind: &str, matches: &dyn Fn(&str, &str) -> bool| rows.iter().filter(|row| row.first() == Some(&kind) && row.len() == 6 && matches(row[1], row[2])).cloned().collect::<Vec<_>>();
        // The tables the last round's calls named, as the server reads a name a call writes.
        for name in std::mem::take(&mut named) {
            let matched = table_rows("table", &|database, table| name == format!("{database}.{table}") || name == table);
            if matched.is_empty() {
                capabilities.unknown_tables();
            }
            for row in matched {
                capabilities.touch(table_name(row[1], row[2]), Access::Read);
            }
        }
        for (name, first) in reached.calls.iter().filter(|(name, _)| !OWN_SYNTAX.contains(&name.as_str())) {
            let Some(row) = rows.iter().find(|row| row.first() == Some(&"function") && row.get(1) == Some(&name.as_str())) else {
                unread(&mut capabilities);
                continue;
            };
            let (origin, categories) = (row.get(2).copied().unwrap_or_default(), row.get(3).copied().unwrap_or_default());
            match origin {
                // Its body is in the tree, in its place.
                "SQLUserDefined" => {}
                "System" => {
                    if EXTERNAL.contains(&name.as_str()) || categories.split(',').any(|category| category.trim() == "AI") {
                        capabilities.external = true;
                    }
                    let names = if categories.trim() == "Dictionary" {
                        Some(&mut dictionary_names)
                    } else if JOINS.contains(&name.as_str()) {
                        Some(&mut named)
                    } else {
                        None
                    };
                    match (names, first) {
                        (Some(names), Some(first)) => {
                            names.insert(first.clone());
                        }
                        (Some(_), None) => capabilities.unknown_tables(),
                        (None, _) => {}
                    }
                }
                _ => unread(&mut capabilities),
            }
        }
        for name in &reached.tables {
            // A name with what the server writes of FINAL after it, which a name may hold too: either.
            let bare = name.rsplit_once(", final: ").map(|(bare, _)| bare);
            let matched = table_rows("table", &|database, table| [Some(name.as_str()), bare].contains(&Some(format!("{database}.{table}").as_str())));
            if matched.is_empty() {
                unread(&mut capabilities);
            }
            for row in matched {
                let (database, table, engine, query) = (row[1], row[2], row[3], row[4]);
                capabilities.touch(table_name(database, table), Access::Read);
                match engine {
                    _ if database == "system" || keeps(engine) || passes(engine) => {}
                    // A view's query, read in the next round, once however many times it is read.
                    "View" if query.is_empty() => unread(&mut capabilities),
                    "View" => {
                        if views.insert(table_name(database, table)) {
                            trees.push((query.to_string(), false));
                        }
                    }
                    "Executable" | "ExecutablePool" => unread(&mut capabilities),
                    _ => capabilities.external = true,
                }
            }
        }
        for name in &reached.table_functions {
            let Some(row) = rows.iter().find(|row| row.first() == Some(&"table function") && row.get(1) == Some(&name.as_str())) else {
                // A parameterized view, called as a table function, or one the server does not list.
                unread(&mut capabilities);
                continue;
            };
            match (row.get(2).copied(), name.as_str()) {
                (Some("1"), name) if NAMED.contains(&name) => {}
                (Some("1"), name) if UNNAMED.contains(&name) => capabilities.unknown_tables(),
                (Some("1"), _) | (_, "executable") => unread(&mut capabilities),
                _ => {
                    capabilities.external = true;
                    capabilities.unknown_tables();
                }
            }
        }
        // The table a write writes, its defaults and the views it feeds.
        if let Some(target) = written.take() {
            let matched = table_rows("written", &|_, _| true);
            let Some(row) = matched.first() else {
                unread(&mut capabilities);
                continue;
            };
            capabilities.touch(table_name(row[1], row[2]), Access::Write);
            match row[3] {
                engine if keeps(engine) => {}
                // The tables it passes its rows on to, and the views they feed, are named nowhere here;
                // a write to a view is the server's error, and one to an Executable table runs its command.
                engine if passes(engine) || matches!(engine, "View" | "Executable" | "ExecutablePool") => unread(&mut capabilities),
                _ => capabilities.external = true,
            }
            if target.feeds && row[5] != "0" {
                unread(&mut capabilities);
            }
            let defaults: Vec<&str> = rows.iter().filter(|r| r.first() == Some(&"default") && r.len() == 6 && r[1] == row[1] && r[2] == row[2]).map(|r| r[5]).collect();
            if !defaults.is_empty() {
                trees.push((format!("SELECT {}\nFROM {}", defaults.join(",\n"), table_name(row[1], row[2])), false));
            }
        }
    }
    // Views nested deeper than the engine reads.
    if !trees.is_empty() {
        unread(&mut capabilities);
    }
    Some(capabilities)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Answer, Answers, Need};
    use reylo_engine_core::api::DbError;
    use reylo_engine_core::types::Unknown;
    use serde_json::json;
    use std::collections::BTreeMap;

    /// A server of the database `app`: the tree of each text it is asked, and its catalog's rows,
    /// `(kind, …)` as the engine's questions select them, each answered where the part of a
    /// question that asks for its kind names it.
    #[derive(Default)]
    struct Server {
        trees: Vec<(String, String)>,
        functions: Vec<(&'static str, &'static str, &'static str)>,
        tables: Vec<(&'static str, &'static str, &'static str, String, &'static str)>,
        defaults: Vec<(&'static str, &'static str, &'static str)>,
        table_functions: Vec<(&'static str, &'static str)>,
        dictionaries: Vec<(&'static str, &'static str)>,
        /// The parse of each text, and what the catalog says of what may run as one is described.
        parsed: Vec<(String, String)>,
        runs: Vec<[&'static str; 5]>,
    }

    impl Server {
        fn new() -> Server {
            Server { functions: vec![("upper", "System", "String"), ("materialize", "System", "Other"), ("count", "System", "")], ..Server::default() }
        }

        fn tree(mut self, text: &str, tree: &str) -> Server {
            self.trees.push((text.to_string(), tree.to_string()));
            self
        }

        fn table(mut self, database: &'static str, name: &'static str, engine: &'static str) -> Server {
            self.tables.push((database, name, engine, String::new(), "0"));
            self
        }

        fn view(mut self, name: &'static str, query: &str) -> Server {
            self.tables.push(("app", name, "View", query.to_string(), "0"));
            self
        }

        fn answer(&self, sql: &str) -> Result<Vec<Vec<Value>>, DbError> {
            let missing = || DbError { message: format!("Code: 62. DB::Exception: no answer for {sql}"), code: Some("62".into()), position: None };
            if sql == RUNS {
                return Ok(self.runs.iter().map(|row| row.iter().map(|value| json!(value)).collect()).collect());
            }
            if let Some(text) = sql.strip_prefix(crate::clickhouse::PARSED) {
                let (_, tree) = self.parsed.iter().find(|(asked, _)| asked == text).ok_or_else(missing)?;
                return Ok(tree.lines().map(|line| vec![json!(line)]).collect());
            }
            // The tree of a text, or of the text asked with SETTINGS where the server gives no other for that.
            if let Some(text) = sql.strip_prefix(crate::clickhouse::TREE) {
                let found = |text: &str| self.trees.iter().find(|(asked, _)| asked == text).map(|(_, tree)| tree);
                let tree = found(text).or_else(|| text.strip_suffix(SETTINGS).and_then(found)).ok_or_else(missing)?;
                return Ok(tree.lines().map(|line| vec![json!(line)]).collect());
            }
            let quoted = |text: &str| literal(text);
            if sql.starts_with("SELECT database, name FROM system.dictionaries") {
                return Ok(self.dictionaries.iter().filter(|(database, name)| sql.contains(&quoted(&format!("{database}.{name}"))) || sql.contains(&quoted(name))).map(|(database, name)| vec![json!(database), json!(name)]).collect());
            }
            let mut rows = Vec::new();
            for part in sql.split("\nUNION ALL ") {
                let kind = part.strip_prefix("SELECT '").and_then(|rest| rest.split_once('\'')).map(|(kind, _)| kind).ok_or_else(missing)?;
                let row = |values: [&str; 6]| values.iter().map(|value| json!(value)).collect::<Vec<Value>>();
                match kind {
                    "function" => rows.extend(self.functions.iter().filter(|(name, ..)| part.contains(&quoted(name))).map(|(name, origin, categories)| row(["function", name, origin, categories, "", ""]))),
                    "table" => rows.extend(
                        self.tables
                            .iter()
                            .filter(|(database, name, ..)| part.contains(&quoted(&format!("{database}.{name}"))) || (*database == "app" && part.contains(&quoted(name))))
                            .map(|(database, name, engine, query, feeds)| row(["table", database, name, engine, query, feeds])),
                    ),
                    "written" => rows.extend(
                        self.tables
                            .iter()
                            .filter(|(database, name, ..)| part.contains(&format!("name = {}", quoted(name))) && (part.contains(&format!("database = {}", quoted(database))) || (*database == "app" && part.contains("database = currentDatabase()"))))
                            .map(|(database, name, engine, query, feeds)| row(["written", database, name, engine, query, feeds])),
                    ),
                    "default" => rows.extend(self.defaults.iter().filter(|(table, ..)| part.contains(&format!("table = {}", quoted(table)))).map(|(table, column, expression)| row(["default", "app", table, column, "DEFAULT", expression]))),
                    "table function" => rows.extend(self.table_functions.iter().filter(|(name, _)| part.contains(&quoted(name))).map(|(name, allowed)| row(["table function", name, allowed, "", "", ""]))),
                    _ => return Err(missing()),
                }
            }
            Ok(rows)
        }
    }

    /// What `of` says, each question it asks answered by `server`, with every question asked.
    fn run<T>(server: &Server, of: impl Fn(&Host) -> Lazy<T>) -> (T, Vec<String>) {
        let mut answers = Answers::new();
        let mut asked = Vec::new();
        loop {
            let host = Host::new(&answers);
            if let Some(answer) = of(&host) {
                return (answer, asked);
            }
            for need in host.needs() {
                let Need::Query { id, sql, .. } = need else { panic!("ClickHouse asks no describe") };
                asked.push(sql.clone());
                answers.insert(
                    id,
                    match server.answer(&sql) {
                        Ok(rows) => Answer::Rows { rows },
                        Err(error) => Answer::Error { error },
                    },
                );
            }
        }
    }

    fn select(server: &Server, text: &str) -> Capabilities {
        run(server, |host| of_select(text, false, host)).0
    }

    /// A query's tree that reads `table` and has each of `nodes`, a node a line, in its list.
    fn query(table: &str, nodes: &[&str]) -> String {
        let mut out = format!("QUERY id: 0\n  PROJECTION COLUMNS\n{}  PROJECTION\n    LIST id: 1, nodes: {}\n", nodes.iter().enumerate().map(|(i, _)| format!("    c{i} String\n")).collect::<String>(), nodes.len());
        for node in nodes {
            out.push_str(&format!("      {node}\n"));
        }
        out.push_str(&format!("  JOIN TREE\n    TABLE id: 90, alias: __table1, table_name: {table}"));
        out
    }

    fn tables(named: &[(&str, Access)]) -> CapabilityTables {
        CapabilityTables::Named(named.iter().map(|(name, access)| (name.to_string(), *access)).collect::<BTreeMap<_, _>>())
    }

    fn unread_capabilities() -> Capabilities {
        Capabilities { tables: CapabilityTables::Unknown(Unknown::Unknown), ddl: true, session: true, external: true, ..Capabilities::default() }
    }

    const UPPER: &str = "FUNCTION id: 2, function_name: upper, function_type: ordinary, result_type: String\n        ARGUMENTS\n          LIST id: 3, nodes: 1\n            COLUMN id: 4, column_name: name, result_type: String, source_id: 90";

    #[test]
    fn a_select_of_stored_tables_and_the_servers_own_functions_does_nothing_but_read() {
        let server = Server::new().tree("SELECT upper(name) FROM t", &query("app.t", &[UPPER])).table("app", "t", "ReplicatedMergeTree");
        let capabilities = select(&server, "SELECT upper(name) FROM t");
        assert_eq!(capabilities, Capabilities { tables: tables(&[("app.t", Access::Read)]), ..Capabilities::default() });
        assert!(reads_only(&capabilities));
        // A query with no FROM reads `system.one`, which is named for none.
        let server = Server::new().tree("SELECT 1", &query("system.one", &["CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8"]));
        assert_eq!(run(&server, |host| of_select("SELECT 1", false, host)), (Capabilities::default(), vec![format!("{}SELECT 1", crate::clickhouse::TREE)]));
    }

    #[test]
    fn a_scalar_subquery_the_server_left_out_of_the_tree_is_read_from_the_tree_asked_again() {
        let hidden = query("system.one", &["FUNCTION id: 2, function_name: __getScalar, function_type: ordinary, result_type: Array(UInt64)\n        ARGUMENTS\n          LIST id: 3, nodes: 1\n            CONSTANT id: 4, constant_value: '1234', constant_value_type: String"]);
        let text = "SELECT (SELECT groupArray(generateSerialID('s')) FROM numbers(1000)) AS ids";
        let mut server = Server::new().tree(text, &hidden).tree(&format!("{text}{SETTINGS}"), SERIAL);
        server.functions.extend([("__getScalar", "System", "Internal"), ("generateSerialID", "System", "Other")]);
        let (capabilities, asked) = run(&server, |host| of_select(text, false, host));
        assert_eq!(capabilities, Capabilities { external: true, ..Capabilities::default() });
        assert_eq!(asked[..2], [format!("{}{text}", crate::clickhouse::TREE), format!("{}{text}{SETTINGS}", crate::clickhouse::TREE)]);
        // One the tree asked again still leaves out.
        let still = Server { trees: vec![(text.to_string(), hidden)], ..Server::new() };
        assert_eq!(select(&still, text), unread_capabilities());
    }

    /// ClickHouse 26.9's tree of `SELECT (SELECT generateSerialID('s2')) AS id`: the scalar
    /// subquery folded into a constant, the query it ran under it.
    const SERIAL: &str = "QUERY id: 0
  PROJECTION COLUMNS
    id Nullable(UInt64)
  PROJECTION
    LIST id: 1, nodes: 1
      CONSTANT id: 2, constant_value: UInt64_0, constant_value_type: Nullable(UInt64)
        EXPRESSION
          QUERY id: 3, is_subquery: 1
            PROJECTION COLUMNS
              generateSerialID('s2') UInt64
            PROJECTION
              LIST id: 4, nodes: 1
                FUNCTION id: 5, function_name: generateSerialID, function_type: ordinary, result_type: UInt64
                  ARGUMENTS
                    LIST id: 6, nodes: 1
                      CONSTANT id: 7, constant_value: 's2', constant_value_type: String
            JOIN TREE
              TABLE id: 8, table_name: system.one
  JOIN TREE
    TABLE id: 9, alias: __table1, table_name: system.one";

    /// ClickHouse 26.9's tree of `SELECT side_effect('x') AS r`, an executable function folded into a constant.
    const EXECUTABLE: &str = "QUERY id: 0
  PROJECTION COLUMNS
    r String
  PROJECTION
    LIST id: 1, nodes: 1
      CONSTANT id: 2, constant_value: 'ran:x', constant_value_type: String
        EXPRESSION
          FUNCTION id: 3, function_name: side_effect, function_type: ordinary, result_type: String
            ARGUMENTS
              LIST id: 4, nodes: 1
                CONSTANT id: 5, constant_value: 'x', constant_value_type: String
  JOIN TREE
    TABLE id: 6, alias: __table1, table_name: system.one";

    #[test]
    fn a_function_is_what_the_server_says_it_is_where_a_constant_or_a_scalar_subquery_hides_it() {
        let mut server = Server::new().tree("serial", SERIAL).tree("executable", EXECUTABLE).tree("ai", &query("app.t", &["FUNCTION id: 2, function_name: aiGenerate, function_type: ordinary, result_type: String"]));
        server.functions.extend([("generateSerialID", "System", "Other"), ("side_effect", "ExecutableUserDefined", ""), ("aiGenerate", "System", "AI")]);
        let server = server.table("app", "t", "MergeTree");
        // generateSerialID advances a counter in Keeper on every call.
        let serial = select(&server, "serial");
        assert_eq!(serial, Capabilities { external: true, ..Capabilities::default() });
        assert!(!reads_only(&serial));
        // An executable function runs a command the engine does not read.
        assert_eq!(select(&server, "executable"), unread_capabilities());
        // An AI function calls a model's provider.
        assert_eq!(select(&server, "ai"), Capabilities { tables: tables(&[("app.t", Access::Read)]), external: true, ..Capabilities::default() });
        // A WebAssembly function, and a function the server does not list, are code the engine does not read.
        let mut server = Server::new().tree("wasm", &query("app.t", &["FUNCTION id: 2, function_name: wasm_f, function_type: ordinary, result_type: String"]));
        server.functions.push(("wasm_f", "WasmUserDefined", ""));
        let server = server.tree("unlisted", &query("app.t", &["FUNCTION id: 2, function_name: nowhere, function_type: ordinary, result_type: String"])).table("app", "t", "MergeTree");
        assert_eq!(select(&server, "wasm"), unread_capabilities());
        assert_eq!(select(&server, "unlisted"), unread_capabilities());
        // An aggregate is the server's own, asked of the catalog under no name: a combinator's name is none it lists.
        let server = Server::new().tree("sum", &query("app.t", &["FUNCTION id: 2, function_name: sumIf, function_type: aggregate, result_type: UInt64"])).table("app", "t", "MergeTree");
        assert!(reads_only(&select(&server, "sum")));
    }

    /// ClickHouse 26.9's tree of `SELECT 1 AS x FROM users a CROSS JOIN users b WHERE exists(SELECT 1 FROM users)`,
    /// whose joined tables stand under sections, and whose EXISTS is a function no catalog lists.
    const JOINED: &str = "QUERY id: 0
  PROJECTION COLUMNS
    x UInt8
  PROJECTION
    LIST id: 1, nodes: 1
      CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8
  JOIN TREE
    CROSS JOIN id: 4
      TABLE EXPRESSION
        TABLE id: 5, alias: __table1, table_name: app.users
      TABLE EXPRESSION
        TABLE id: 6, alias: __table2, table_name: app.users
  WHERE
    FUNCTION id: 7, function_name: exists, function_type: ordinary
      ARGUMENTS
        LIST id: 8, nodes: 1
          QUERY id: 9, is_subquery: 1
            PROJECTION COLUMNS
              1 UInt8
            PROJECTION
              LIST id: 10, nodes: 1
                CONSTANT id: 11, constant_value: UInt64_1, constant_value_type: UInt8
            JOIN TREE
              TABLE id: 12, table_name: app.users";

    #[test]
    fn a_join_s_sections_and_exists_are_read_as_the_server_writes_them() {
        let server = Server::new().tree("joined", JOINED).table("app", "users", "MergeTree");
        let (capabilities, asked) = run(&server, |host| of_select("joined", false, host));
        assert_eq!(capabilities, Capabilities { tables: tables(&[("app.users", Access::Read)]), ..Capabilities::default() });
        assert!(!asked.iter().any(|sql| sql.contains("'exists'")), "{asked:?}");
    }

    #[test]
    fn what_the_tree_does_not_show_is_unread() {
        let server = Server::new()
            .tree("scalar", &query("app.t", &["FUNCTION id: 2, function_name: __getScalar, function_type: ordinary, result_type: Array(UInt64)"]))
            .tree("unresolved", &query("app.t", &["IDENTIFIER id: 2, identifier: x"]))
            .tree("broken", "QUERY id: 0\n      LIST id: 1, nodes: 1")
            .table("app", "t", "MergeTree");
        for text in ["scalar", "unresolved", "broken", "refused"] {
            assert_eq!(select(&server, text), unread_capabilities(), "{text}");
        }
        // ClickHouse 26.9's tree of a WITH query whose name holds a line break and a section's header,
        // under which the rest of it would stand as a query's column names.
        let named = "QUERY id: 0
  PROJECTION COLUMNS
    r String
  PROJECTION
    LIST id: 1, nodes: 1
      COLUMN id: 2, column_name: r, result_type: String, source_id: 3
  JOIN TREE
    QUERY id: 3, alias: __table1, is_subquery: 1, is_cte: 1, cte_name: w
    PROJECTION COLUMNS
      z
      PROJECTION COLUMNS
        r String
      PROJECTION
        LIST id: 4, nodes: 1
          FUNCTION id: 5, function_name: side_effect, function_type: ordinary, result_type: String
            ARGUMENTS
              LIST id: 6, nodes: 1
                COLUMN id: 7, column_name: name, result_type: String, source_id: 8
      JOIN TREE
        TABLE id: 8, alias: __table2, table_name: app.t";
        let mut server = Server::new().tree("named", named).table("app", "t", "MergeTree");
        server.functions.push(("side_effect", "ExecutableUserDefined", ""));
        assert_eq!(select(&server, "named"), unread_capabilities());
        // A name with a line break, or an escape that may stand for one, may write a line of the
        // tree's own: no tree of the text is asked.
        for text in ["SELECT 1 AS `a\nb`", "SELECT 1 AS \"a\\nb\"", "SELECT * FROM `t\\x0a`"] {
            let (capabilities, asked) = run(&Server::new(), |host| of_select(text, false, host));
            assert_eq!((capabilities, asked), (unread_capabilities(), Vec::new()), "{text}");
        }
        // A line break in an alias inside a lambda parts the call's line in two, and the call is
        // read where its field stands; a typographic quote is a name's too.
        let parted = "QUERY id: 0\n  PROJECTION COLUMNS\n    a Array(String)\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, function_name: arrayMap, function_type: ordinary, result_type: Array(String)\n        ARGUMENTS\n          LIST id: 3, nodes: 1\n            LAMBDA id: 4\n              EXPRESSION\n                FUNCTION id: 6, alias: x\n                  q, function_name: side_effect, function_type: ordinary, result_type: String";
        let mut server = Server::new().tree("parted", parted);
        server.functions.extend([("arrayMap", "System", "Arrays"), ("side_effect", "ExecutableUserDefined", "")]);
        assert_eq!(select(&server, "parted"), unread_capabilities());
        let (capabilities, asked) = run(&Server::new(), |host| of_select("SELECT 1 AS “a\nb”", false, host));
        assert_eq!((capabilities, asked), (unread_capabilities(), Vec::new()));
        // A filter every result row is given is SQL the tree writes as text.
        let server = Server::new().tree("SELECT 1", &query("system.one", &["CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8"]));
        assert_eq!(run(&server, |host| of_select("SELECT 1", true, host)).0, unread_capabilities());
        // A text holds what writes a field only in a constant's value, which the server escapes.
        let server = Server::new().tree("text", &query("app.t", &["CONSTANT id: 2, alias: label, constant_value: 'function_name: side_effect, table_name: app.ex', constant_value_type: String"])).table("app", "t", "MergeTree");
        assert!(reads_only(&select(&server, "text")));
        // An identifier the server left unresolved stands only as a table function's own argument.
        let server = Server::new().tree("argument", "QUERY id: 0\n  PROJECTION COLUMNS\n    x UInt8\n  PROJECTION\n    LIST id: 1, nodes: 1\n      CONSTANT id: 2, constant_value: UInt64_1, constant_value_type: UInt8\n  JOIN TREE\n    TABLE_FUNCTION id: 3, alias: __table1, table_function_name: numbers\n      SETTINGS\n        IDENTIFIER id: 4, identifier: ex");
        let mut server = server;
        server.table_functions.push(("numbers", "1"));
        assert_eq!(select(&server, "argument"), unread_capabilities());
        // An alias that writes a function's field only adds a name to ask of the catalog: the server
        // writes its own after it.
        let mut server = Server::new().tree("aliased", &query("app.t", &["FUNCTION id: 2, alias: x, function_name: upper, function_name: side_effect, function_type: ordinary, result_type: String"])).table("app", "t", "MergeTree");
        server.functions.push(("side_effect", "ExecutableUserDefined", ""));
        assert_eq!(select(&server, "aliased"), unread_capabilities());
    }

    #[test]
    fn a_table_is_read_by_its_engine_and_a_view_by_its_query() {
        let server = Server::new()
            .tree("SELECT * FROM v2", &query("app.v2", &[]))
            .view("v2", "SELECT id, name FROM app.t")
            .tree("SELECT id, name FROM app.t", &query("app.t", &[]))
            .table("app", "t", "MergeTree")
            .tree("SELECT * FROM v", &query("app.v", &[]))
            .view("v", "SELECT side_effect('in_view') AS r")
            .tree("SELECT side_effect('in_view') AS r", EXECUTABLE)
            .tree("ex", &query("app.ex", &[]))
            .table("app", "ex", "Executable")
            .tree("url", &query("app.u", &[]))
            .table("app", "u", "URL")
            .tree("system", &query("system.columns", &[]))
            .table("system", "columns", "SystemColumns")
            .tree("final", "QUERY id: 0\n  PROJECTION COLUMNS\n    id UInt64\n  PROJECTION\n    LIST id: 1, nodes: 1\n      COLUMN id: 2, column_name: id, result_type: UInt64, source_id: 3\n  JOIN TREE\n    TABLE id: 3, alias: __table1, table_name: app.odd.name, x, final: 1")
            .table("app", "odd.name, x", "ReplacingMergeTree");
        let mut server = server;
        server.functions.push(("side_effect", "ExecutableUserDefined", ""));
        let viewed = select(&server, "SELECT * FROM v2");
        assert_eq!(viewed, Capabilities { tables: tables(&[("app.t", Access::Read), ("app.v2", Access::Read)]), ..Capabilities::default() });
        assert!(reads_only(&viewed));
        assert_eq!(select(&server, "SELECT * FROM v"), unread_capabilities());
        assert_eq!(select(&server, "ex"), unread_capabilities());
        assert_eq!(select(&server, "url"), Capabilities { tables: tables(&[("app.u", Access::Read)]), external: true, ..Capabilities::default() });
        assert!(reads_only(&select(&server, "system")));
        assert_eq!(select(&server, "final").tables, tables(&[("app.`odd.name, x`", Access::Read)]));
        // A table whose name writes the field of another's is looked up by its whole name, and one
        // whose name ends as FINAL is written after a name, by both readings.
        let server = Server::new()
            .tree("posing", &query("app.x, table_name: app.t", &[]))
            .table("app", "x, table_name: app.t", "Executable")
            .table("app", "t", "MergeTree")
            .tree("final", &query("app.t, final: 1", &[]))
            .table("app", "t, final: 1", "Executable");
        assert_eq!(select(&server, "posing"), unread_capabilities());
        assert_eq!(select(&server, "final"), unread_capabilities());
        // Views nested as deep as the engine reads, each over the next and the last over a table,
        // and one deeper.
        let nested = |views: usize| {
            let mut server = Server::new().tree("nested", &query("app.v0", &[])).table("app", "t", "MergeTree");
            for depth in 0..views {
                let next = if depth + 1 == views { "app.t".to_string() } else { format!("app.v{}", depth + 1) };
                let text = format!("SELECT * FROM {next}");
                server = server.view(Box::leak(format!("v{depth}").into_boxed_str()), &text).tree(&text, &query(&next, &[]));
            }
            select(&server, "nested")
        };
        assert!(reads_only(&nested(DEPTH - 1)));
        assert_eq!(nested(DEPTH), unread_capabilities());
    }

    #[test]
    fn a_table_function_is_read_by_what_the_server_lets_a_read_only_user_call() {
        let function = |name: &str| format!("QUERY id: 0\n  PROJECTION COLUMNS\n    x UInt64\n  PROJECTION\n    LIST id: 1, nodes: 1\n      COLUMN id: 2, column_name: x, result_type: UInt64, source_id: 3\n  JOIN TREE\n    TABLE_FUNCTION id: 3, alias: __table1, table_function_name: {name}");
        let mut server = Server::new();
        for name in ["numbers", "merge", "executable", "pv", "eval", "view"] {
            server = server.tree(name, &function(name));
        }
        // A table function's argument it reads itself, a format's name, is one the server leaves unresolved.
        let server = server.tree("url", &format!("{}\n      ARGUMENTS\n        LIST id: 4, nodes: 2\n          CONSTANT id: 5, constant_value: 'http://127.0.0.1:9/x.csv', constant_value_type: String\n          IDENTIFIER id: 6, identifier: CSV", function("url")));
        let mut server = server;
        server.table_functions.extend([("numbers", "1"), ("url", "0"), ("merge", "1"), ("executable", "0"), ("eval", "1"), ("view", "1")]);
        assert_eq!(select(&server, "numbers"), Capabilities::default());
        assert_eq!(select(&server, "url"), Capabilities { tables: CapabilityTables::Unknown(Unknown::Unknown), external: true, ..Capabilities::default() });
        // merge() reads tables its arguments name, which the tree does not: it still only reads.
        let merged = select(&server, "merge");
        assert!(merged.tables_unknown() && reads_only(&merged));
        assert_eq!(select(&server, "executable"), unread_capabilities());
        // eval() runs a query a text holds, whatever the server lets a read-only user call, and the
        // tree holds view()'s query unread.
        assert_eq!(select(&server, "eval"), unread_capabilities());
        assert_eq!(select(&server, "view"), unread_capabilities());
        // A parameterized view, called as a table function: its query is none alone.
        assert_eq!(select(&server, "pv"), unread_capabilities());
    }

    #[test]
    fn a_dictionary_and_a_join_table_are_named_by_the_call_that_reads_them() {
        let call = |name: &str, first: &str| format!("FUNCTION id: 2, function_name: {name}, function_type: ordinary, result_type: String\n        ARGUMENTS\n          LIST id: 3, nodes: 2\n            CONSTANT id: 4, constant_value: '{first}', constant_value_type: String\n            CONSTANT id: 5, constant_value: 'x', constant_value_type: String");
        let mut server = Server::new().tree("both", &query("app.t", &[&call("dictGet", "app.d"), &call("joinGet", "j")])).tree("config", &query("app.t", &[&call("dictGet", "regions")])).tree("gone", &query("app.t", &[&call("dictGet", "nowhere")]));
        server.functions.extend([("dictGet", "System", "Dictionary"), ("joinGet", "System", "Other")]);
        server.dictionaries.extend([("app", "d"), ("", "regions")]);
        let server = server.table("app", "t", "MergeTree").table("app", "j", "Join");
        let both = select(&server, "both");
        assert_eq!(both, Capabilities { tables: tables(&[("app.d", Access::Read), ("app.j", Access::Read), ("app.t", Access::Read)]), ..Capabilities::default() });
        assert!(reads_only(&both));
        // A dictionary of the server's configuration has no database.
        assert_eq!(select(&server, "config").tables, tables(&[("app.t", Access::Read), ("regions", Access::Read)]));
        let gone = select(&server, "gone");
        assert!(gone.tables_unknown() && reads_only(&gone));
    }

    #[test]
    fn a_write_writes_its_table_and_runs_its_defaults_and_its_views() {
        let values = "SELECT\n(\n1, 'a'\n)";
        let constants = query("system.one", &["CONSTANT id: 2, constant_value: Tuple_(UInt64_1, 'a'), constant_value_type: Tuple(UInt8, String)"]);
        let mut server = Server::new().tree(values, &constants).table("app", "t", "MergeTree").table("app", "u", "URL").table("app", "ids", "MergeTree").table("app", "buffered", "Buffer");
        server.tables.push(("app", "fed", "MergeTree", String::new(), "1"));
        server.defaults.push(("ids", "id", "generateSerialID('ids')"));
        server.functions.push(("generateSerialID", "System", "Other"));
        let server = server.tree("SELECT generateSerialID('ids')\nFROM app.ids", &query("app.ids", &["FUNCTION id: 2, function_name: generateSerialID, function_type: ordinary, result_type: UInt64"]));
        let write = |table: &'static str, defaults: bool, feeds: bool| move |host: &Host| of_write(Some(vec![values.to_string()]), Some(Target::Table(Written { database: None, table: table.to_string(), defaults, feeds })), host);
        assert_eq!(run(&server, write("t", true, true)).0, Capabilities { tables: tables(&[("app.t", Access::Write)]), ..Capabilities::default() });
        assert_eq!(run(&server, write("u", true, true)).0, Capabilities { tables: tables(&[("app.u", Access::Write)]), external: true, ..Capabilities::default() });
        // A table that passes its rows on writes tables nothing here names, and feeds their views.
        assert_eq!(run(&server, write("buffered", true, true)).0, unread_capabilities());
        // A default that writes a counter in Keeper, which the defaults' own SELECT shows.
        assert_eq!(run(&server, write("ids", true, true)).0, Capabilities { tables: tables(&[("app.ids", Access::Write)]), external: true, ..Capabilities::default() });
        assert_eq!(run(&server, write("ids", false, false)).0, Capabilities { tables: tables(&[("app.ids", Access::Write)]), ..Capabilities::default() });
        // An INSERT runs the materialized views its table feeds; a DELETE does not.
        assert_eq!(run(&server, write("fed", true, true)).0, unread_capabilities());
        assert_eq!(run(&server, write("fed", false, false)).0, Capabilities { tables: tables(&[("app.fed", Access::Write)]), ..Capabilities::default() });
        // A table function's rows go where its arguments say; a write with no SELECT to read, or no table, is unread.
        assert_eq!(run(&server, |host| of_write(Some(vec![values.to_string()]), Some(Target::Function), host)).0, Capabilities { tables: CapabilityTables::Unknown(Unknown::Unknown), external: true, ..Capabilities::default() });
        assert_eq!(run(&server, |host| of_write(None, Some(Target::Table(Written { database: None, table: "t".into(), defaults: true, feeds: true })), host)).0, unread_capabilities());
        assert_eq!(run(&server, |host| of_write(Some(Vec::new()), Some(Target::Unnamed), host)).0, unread_capabilities());
        assert_eq!(run(&server, write("missing", true, true)).0, unread_capabilities());
    }

    /// A server whose catalog has an executable function, `side_effect`, an AI function, a SQL
    /// function over the first, `generateSerialID`, an Executable table `ex`, and a view `v` whose
    /// query calls `side_effect` on a constant, each statement parsed as ClickHouse 26.9 parses it.
    fn checking() -> Server {
        let mut server = Server::new();
        server.runs = vec![
            ["function", "side_effect", "0", "ExecutableUserDefined", ""],
            ["function", "aiGenerate", "0", "System", "AI"],
            ["function", "AIGenerate", "1", "System", ""],
            ["function", "generateSerialID", "0", "System", "Other"],
            ["sql", "wrapped", "", "", "CREATE FUNCTION wrapped AS x -> side_effect(x)"],
            ["table", "app", "ex", "Executable", ""],
            ["table", "app", "v", "View", "SELECT side_effect('in_view') AS r"],
            ["database", "app", "", "", ""],
        ];
        let call = |name: &str, argument: &str| format!("QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, alias: r, function_name: {name}, function_type: ordinary\n        ARGUMENTS\n          LIST id: 3, nodes: 1\n            {argument}\n  JOIN TREE\n    IDENTIFIER id: 5, identifier: t");
        let constant = "CONSTANT id: 4, constant_value: 'x', constant_value_type: String";
        let column = "IDENTIFIER id: 4, identifier: name";
        let reading = |name: &str| format!("QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      IDENTIFIER id: 2, identifier: x\n  JOIN TREE\n    {name}");
        server.parsed = vec![
            ("constant".into(), call("side_effect", constant)),
            ("column".into(), call("side_effect", column)),
            ("ai".into(), call("AIGenerate", constant)),
            ("serial".into(), call("generateSerialID", constant)),
            ("wrapped".into(), call("wrapped", constant)),
            ("wrapped column".into(), call("wrapped", column)),
            ("parameter".into(), "QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, alias: r, function_name: side_effect, function_type: ordinary\n        ARGUMENTS\n          LIST id: 3, nodes: 1\n            FUNCTION id: 4, function_name: materialize, function_type: ordinary\n              ARGUMENTS\n                LIST id: 5, nodes: 1\n                  FUNCTION id: 6, function_name: defaultValueOfTypeName, function_type: ordinary\n                    ARGUMENTS\n                      LIST id: 7, nodes: 1\n                        CONSTANT id: 8, constant_value: 'String /*reylo 0*/', constant_value_type: String\n  JOIN TREE\n    IDENTIFIER id: 9, identifier: system.one".into()),
            ("parameter materialized".into(), "QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, alias: r, function_name: side_effect, function_type: ordinary\n        ARGUMENTS\n          LIST id: 3, nodes: 1\n            FUNCTION id: 10, function_name: materialize, function_type: ordinary\n              ARGUMENTS\n                LIST id: 11, nodes: 1\n                  FUNCTION id: 4, function_name: materialize, function_type: ordinary\n                    ARGUMENTS\n                      LIST id: 5, nodes: 1\n                        FUNCTION id: 6, function_name: defaultValueOfTypeName, function_type: ordinary\n                          ARGUMENTS\n                            LIST id: 7, nodes: 1\n                              CONSTANT id: 8, constant_value: 'String /*reylo 0*/', constant_value_type: String\n  JOIN TREE\n    IDENTIFIER id: 9, identifier: system.one".into()),
            ("materialized".into(), "QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, alias: b, function_name: arrayMap, function_type: ordinary\n        ARGUMENTS\n          LIST id: 3, nodes: 2\n            LAMBDA id: 4\n              ARGUMENTS id: 5\n                ARGUMENT id: 0, name: y\n              EXPRESSION \n                FUNCTION id: 6, function_name: side_effect, function_type: ordinary\n                  ARGUMENTS\n                    LIST id: 7, nodes: 1\n                      FUNCTION id: 8, function_name: materialize, function_type: ordinary\n                        ARGUMENTS\n                          LIST id: 9, nodes: 1\n                            IDENTIFIER id: 10, identifier: y\n            CONSTANT id: 11, constant_value: Array_['a'], constant_value_type: Array(String)\n  JOIN TREE\n    IDENTIFIER id: 12, identifier: system.one".into()),
            ("lambda".into(), "QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      FUNCTION id: 2, alias: b, function_name: arrayMap, function_type: ordinary\n        ARGUMENTS\n          LIST id: 3, nodes: 2\n            LAMBDA id: 4\n              ARGUMENTS id: 5\n                ARGUMENT id: 0, name: y\n              EXPRESSION \n                FUNCTION id: 6, function_name: side_effect, function_type: ordinary\n                  ARGUMENTS\n                    LIST id: 7, nodes: 1\n                      IDENTIFIER id: 10, identifier: y\n            IDENTIFIER id: 11, identifier: tags\n  JOIN TREE\n    IDENTIFIER id: 12, identifier: t".into()),
            ("with".into(), "QUERY id: 0\n  WITH\n    LIST id: 1, nodes: 1\n      CONSTANT id: 2, alias: k, constant_value: 'x', constant_value_type: String\n  PROJECTION\n    LIST id: 3, nodes: 1\n      FUNCTION id: 4, alias: a, function_name: side_effect, function_type: ordinary\n        ARGUMENTS\n          LIST id: 5, nodes: 1\n            IDENTIFIER id: 6, identifier: k\n  JOIN TREE\n    IDENTIFIER id: 7, identifier: system.one".into()),
            ("scalar".into(), "QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      QUERY id: 2, alias: c, is_subquery: 1\n        PROJECTION\n          LIST id: 3, nodes: 1\n            FUNCTION id: 4, function_name: generateSerialID, function_type: ordinary\n              ARGUMENTS\n                LIST id: 5, nodes: 1\n                  IDENTIFIER id: 6, identifier: name\n        JOIN TREE\n          IDENTIFIER id: 7, identifier: t\n  JOIN TREE\n    IDENTIFIER id: 9, identifier: system.one".into()),
            ("from".into(), "QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      IDENTIFIER id: 2, identifier: r\n  JOIN TREE\n    QUERY id: 3, is_subquery: 1\n      PROJECTION\n        LIST id: 4, nodes: 1\n          FUNCTION id: 5, alias: r, function_name: side_effect, function_type: ordinary\n            ARGUMENTS\n              LIST id: 6, nodes: 1\n                IDENTIFIER id: 7, identifier: name\n      JOIN TREE\n        IDENTIFIER id: 8, identifier: t".into()),
            ("table".into(), reading("IDENTIFIER id: 3, identifier: ex")),
            ("qualified".into(), reading("IDENTIFIER id: 3, identifier: app.ex")),
            ("function".into(), reading("TABLE_FUNCTION id: 3, table_function_name: executable")),
            ("view".into(), reading("IDENTIFIER id: 3, identifier: v")),
            ("SELECT side_effect('in_view') AS r".into(), call("side_effect", constant)),
            ("parted".into(), "QUERY id: 0\n  PROJECTION\n    LIST id: 1, nodes: 1\n      IDENTIFIER id: 2, alias: a\n      b, function_name: side_effect, function_type: ordinary\n  JOIN TREE\n    IDENTIFIER id: 3, identifier: t".into()),
        ];
        server
    }

    #[test]
    fn checking_a_statement_runs_nothing_past_the_server() {
        let server = checking();
        let refused = |text: &str| run(&server, |host| runs_while_checked(&[text.to_string()], host)).0;
        // A call the server computes as it reads: no column among its arguments, a parameter's
        // value, a name a WITH clause gives a constant, a lambda's parameter over a constant; and an
        // AI function by a name that stands for it, and a SQL function whose definition calls one.
        for text in ["constant", "ai", "parameter", "with", "lambda", "wrapped"] {
            let why = refused(text).unwrap_or_else(|| panic!("{text}"));
            assert!(why.contains("materialize(…), ClickHouse's own function that turns a constant into a full column"), "{text}: {why}");
        }
        // generateSerialID, computed only as it runs, but in a subquery that gives a value.
        assert!(refused("serial").is_none());
        assert!(refused("scalar").is_some_and(|why| why.contains("outside the subquery")));
        // A command a table or a table function runs as the statement is described, and a view's query.
        for text in ["table", "qualified", "function"] {
            assert!(refused(text).is_some_and(|why| why.contains("runs the command")), "{text}");
        }
        assert!(refused("view").is_some_and(|why| why.contains("materialize")));
        // What the server leaves to the run: a column among the arguments, or one materialize(…)
        // makes; a FROM's subquery that does so.
        for text in ["column", "wrapped column", "materialized", "parameter materialized", "from"] {
            assert_eq!(refused(text), None, "{text}");
        }
        // A name whose line break parts a call's line.
        assert!(refused("parted").is_some_and(|why| why.contains("line break")));
    }

    #[test]
    fn a_table_is_named_as_clickhouse_writes_it() {
        assert_eq!(table_name("app", "t"), "app.t");
        assert_eq!(table_name("we.ird", "t t"), "`we.ird`.`t t`");
        assert_eq!(table_name("app", "a`b\\c"), "app.`a\\`b\\\\c`");
        assert_eq!(table_name("", "regions"), "regions");
        assert_eq!(table_name("app", "1st"), "app.`1st`");
    }
}
