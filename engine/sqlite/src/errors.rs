//! The errors a SQLite statement may raise, where it runs no trigger
//! ([`reylo_engine_core::errors`]): a function the application registers fails the type check, so
//! a trigger is the only code of a user's a statement may set off. Its constraint errors then name
//! only the tables and columns of the unique keys, the NOT NULL columns, the columns of a STRICT
//! table and the indexes of expressions of the tables it writes. A CHECK's name is not in the
//! catalog, so a CHECK's error is not narrowed.

use reylo_engine_core::types::StatementKind;
use crate::capabilities::{changes_key, key_graph};
use crate::host::Host;
use reylo_engine_core::api::{Analysis, Scope};
use reylo_engine_core::errors::Errors;
use reylo_engine_core::host::Lazy;
use serde_json::Value;

/// `{reached}` lists the tables a write reaches ([`crate::capabilities::Keys::reach`]), each
/// matched as SQLite matches a name, whatever its case: a table a key's action reaches is named in
/// lowercase. One row `(code, field, name)` for each name an error may carry: a unique key's
/// columns as SQLite's message lists them, `a, b`.
pub(crate) const ERRORS_QUERY: &str = "with w(t) as (select name from sqlite_schema where type in ('table', 'view') and name collate nocase in ({reached})), \
    keys(t, code, name, columns, expression) as ( \
      select w.t, case i.origin when 'pk' then 'SQLITE_CONSTRAINT_PRIMARYKEY' else 'SQLITE_CONSTRAINT_UNIQUE' end, i.name, \
        (select group_concat(name, ', ') from (select name from pragma_index_info(i.name) order by seqno)), \
        exists (select 1 from pragma_index_xinfo(i.name) x where x.key and x.cid = -2) \
      from w join pragma_index_list(w.t) i where i.\"unique\" \
      union all select w.t, 'SQLITE_CONSTRAINT_PRIMARYKEY', null, (select group_concat(name, ', ') from (select name from pragma_table_info(w.t) where pk > 0 order by pk)), 0 \
      from w where exists (select 1 from pragma_table_info(w.t) where pk > 0)) \
    select code, 'constraint', name from keys where expression \
    union all select code, 'columns', columns from keys where not expression and columns is not null \
    union all select code, 'table', t from keys \
    union all select 'SQLITE_CONSTRAINT_ROWID', 'columns', 'rowid' from w join pragma_table_list(w.t) l where l.type = 'table' and not l.wr \
    union all select 'SQLITE_CONSTRAINT_ROWID', 'table', w.t from w join pragma_table_list(w.t) l where l.type = 'table' and not l.wr \
    union all select 'SQLITE_CONSTRAINT_NOTNULL', 'columns', c.name from w join pragma_table_xinfo(w.t) c where c.\"notnull\" or c.pk > 0 \
    union all select 'SQLITE_CONSTRAINT_NOTNULL', 'table', w.t from w \
    union all select 'SQLITE_CONSTRAINT_DATATYPE', 'columns', c.name from w join pragma_table_list(w.t) l join pragma_table_xinfo(w.t) c where l.strict \
    union all select 'SQLITE_CONSTRAINT_DATATYPE', 'table', w.t from w join pragma_table_list(w.t) l where l.strict";

/// A string literal: a quote doubled.
fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The names each error the statement may raise can carry: `Some(None)` where it may fire a
/// trigger, as it may wherever the host cannot say the schema's triggers, or the parse named no
/// table, or it is no SELECT and names no table it writes, or the host cannot say the names.
pub fn errors(analysis: &Analysis, host: &Host) -> Lazy<Option<Errors>> {
    let Some(tables) = &analysis.tables else { return Some(None) };
    // A SELECT writes no row, so raises none of these errors.
    if tables.write.is_empty() {
        return Some((analysis.kind == Some(StatementKind::Select)).then(Errors::default));
    }
    // What a write reaches: the tables it writes, as SQLite's tree names them, with no schema
    // (`my.table` is one name), and where a row it writes may change a key, the tables a foreign
    // key's action writes in turn, a trigger on any of which opens the statement.
    let (keys, cascades) = (key_graph(host), changes_key(analysis, host));
    let (keys, cascades) = (keys?, cascades?);
    let reached: Vec<String> = keys.reach(&tables.write, cascades).into_iter().filter(|a| a.first).map(|a| a.table).collect();
    let query = ERRORS_QUERY.replace("{reached}", &reached.iter().map(|t| literal(t)).collect::<Vec<_>>().join(", "));
    let Ok(rows) = host.query(&query, Vec::new(), Scope::Statement)? else { return Some(None) };
    // A trigger leaves the error set open, but the database must still read the columns of
    // each write: a view written through a trigger may need a module the database lacks.
    if reached.iter().any(|table| keys.triggered(table)) {
        return Some(None);
    }
    Some(narrowed(&rows))
}

/// What [`ERRORS_QUERY`]'s rows say. A name an extended code's error may carry is one the primary
/// code's may too, which is the code sqlite3 and the sqlite package give, but for the constraint:
/// given the primary code alone, the run time reads a failed CHECK's name or expression into it too,
/// which the catalog does not hold. SQLite's message names a column `table.column`, which the run
/// time splits at the first dot, so a table whose name holds one (`my.table`) is named otherwise
/// there: nothing is narrowed then.
fn narrowed(rows: &[Vec<Value>]) -> Option<Errors> {
    let text = |row: &[Value], k: usize| row.get(k).and_then(Value::as_str).map(str::to_string);
    let mut errors = Errors::default();
    for row in rows {
        if let (Some(code), Some(field), Some(name)) = (text(row, 0), text(row, 1), text(row, 2)) {
            if field == "table" && name.contains('.') {
                return None;
            }
            errors.add(&code, &field, &name);
            if field != "constraint" {
                errors.add("SQLITE_CONSTRAINT", &field, &name);
            }
        }
    }
    Some(errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_name_is_the_primary_code_s_too() {
        let rows = vec![vec![json!("SQLITE_CONSTRAINT_UNIQUE"), json!("columns"), json!("email")], vec![json!("SQLITE_CONSTRAINT_UNIQUE"), json!("table"), json!("users")]];
        assert_eq!(
            serde_json::to_value(narrowed(&rows)).unwrap(),
            json!({ "SQLITE_CONSTRAINT": { "columns": ["email"], "table": ["users"] }, "SQLITE_CONSTRAINT_UNIQUE": { "columns": ["email"], "table": ["users"] } })
        );
        // An index's name is the extended code's alone: the primary code's may be a CHECK's.
        let index = vec![vec![json!("SQLITE_CONSTRAINT_UNIQUE"), json!("constraint"), json!("users_lower_email")]];
        assert_eq!(serde_json::to_value(narrowed(&index)).unwrap(), json!({ "SQLITE_CONSTRAINT_UNIQUE": { "constraint": ["users_lower_email"] } }));
        // `UNIQUE constraint failed: my.table.k` reads as table `my`.
        let dotted = vec![vec![json!("SQLITE_CONSTRAINT_UNIQUE"), json!("columns"), json!("k")], vec![json!("SQLITE_CONSTRAINT_UNIQUE"), json!("table"), json!("my.table")]];
        assert_eq!(narrowed(&dotted), None);
    }
}
