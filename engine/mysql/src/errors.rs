//! The errors a MySQL statement may raise, where it runs only the server's own code
//! ([`reylo_engine_core::errors`]): no trigger fires on a table it writes, and it calls only the
//! server's built-ins, itself and through a view it reads ([`crate::does`]). Its errors then name
//! only the keys, foreign keys, checks and NOT NULL columns of the tables it writes, which is what
//! the run time reads from a MySQL message (src/query-error.ts). A value that does not fit names its
//! column, which may be one the statement makes itself, so that column is never narrowed.

use reylo_engine_core::types::{Capabilities, StatementKind};
use crate::host::Host;
use reylo_engine_core::api::{Analysis, Scope};
use reylo_engine_core::errors::{Does, Errors};
use reylo_engine_core::fresh::Tables;
use reylo_engine_core::host::Lazy;
use serde_json::Value;

/// What a statement reaches through the catalog, each table by its schema and its name, so that an
/// edge that leaves the session's database (a foreign key to or from a table of another schema, a
/// view of one) reaches that table, and never one of the same name in the session's database.
/// `{written}` and `{read}` are lists of string literals, the tables of the session's database the
/// statement writes and reads; `{cascades}` whether a row it writes may change a key another
/// table's foreign key refers to. `w` is what a write reaches: the written tables, a view's tables,
/// and, where `{cascades}`, the tables a foreign key's action writes in turn. `r` is what a read
/// reaches: the read tables and a view's. `fk` and `vt` are the foreign keys and the views' tables
/// it follows, those of Reylo Migrate's shadows left out but the session's own, as the schema's
/// fingerprint leaves them out ([`crate::schema_fingerprint`]): a shadow is made and dropped by
/// each migration check, and no statement names one. `information_schema` lists only what the
/// session's account may see, so a foreign key of a schema the account holds no privilege on is
/// none the walk follows: a view's tables it hides are caught by [`views`], a foreign key's are
/// not, since nothing the account may read lists the foreign keys that refer to a table.
/// [`ERRORS_QUERY`] and the tables of
/// [`crate::capabilities`] are both read off this one walk, written where they say `{walk}`
/// ([`walked`]), so that the errors a statement may raise and the tables it may touch are of the
/// same tables.
pub(crate) const WALK_QUERY: &str = "with recursive \
    fk as (select constraint_schema, constraint_name, table_name, unique_constraint_schema, referenced_table_name, update_rule, delete_rule from information_schema.referential_constraints \
      where (constraint_schema = database() or left(constraint_schema, 13) <> 'reylo_shadow_') and (unique_constraint_schema = database() or left(unique_constraint_schema, 13) <> 'reylo_shadow_')), \
    vt as (select view_schema, view_name, table_schema, table_name from information_schema.view_table_usage \
      where (view_schema = database() or left(view_schema, 13) <> 'reylo_shadow_') and (table_schema = database() or left(table_schema, 13) <> 'reylo_shadow_')), \
    w(s, t) as ( \
      select table_schema, table_name from information_schema.tables where table_schema = database() and table_name in ({written}) \
      union select u.table_schema, u.table_name from vt u join w on u.view_schema = w.s and u.view_name = w.t \
      union select f.constraint_schema, f.table_name from fk f join w on f.unique_constraint_schema = w.s and f.referenced_table_name = w.t \
        where {cascades} and (f.delete_rule in ('CASCADE', 'SET NULL', 'SET DEFAULT') or f.update_rule in ('CASCADE', 'SET NULL', 'SET DEFAULT'))), \
    r(s, t) as (select table_schema, table_name from information_schema.tables where table_schema = database() and table_name in ({read}) \
      union select u.table_schema, u.table_name from vt u join r on u.view_schema = r.s and u.view_name = r.t)";

/// `query` with [`WALK_QUERY`] written where it says `{walk}`, for the tables `written` and `read`
/// of the session's database, a write's rows changing a key a foreign key refers to as `cascades`
/// says.
pub(crate) fn walked(query: &str, written: &[String], read: &[String], cascades: bool) -> String {
    query
        .replace("{walk}", WALK_QUERY)
        .replace("{written}", &list(written.iter().map(String::as_str)))
        .replace("{read}", &list(read.iter().map(String::as_str)))
        .replace("{cascades}", if cascades { "true" } else { "false" })
}

/// One row `('open', why)` for each trigger that may run, for each written table whose triggers
/// the session cannot see (it holds no TRIGGER privilege there, and `information_schema` shows a
/// table's triggers only to one that does), for each view that calls a stored function and for
/// each view whose tables it cannot see, and one `('name', code, field, name)` for each name an
/// error may carry: of every table the walk ([`WALK_QUERY`]) reaches, whichever schema it is in,
/// since a MySQL message names a key, a constraint, a table and a column without its schema.
pub(crate) const ERRORS_QUERY: &str = "{walk}, \
    rel(s, t) as (select s, t from w union select s, t from r) \
    select 'open' as kind, 'trigger' as code, cast(g.trigger_name as char) as field, cast(null as char) as name from information_schema.triggers g join w on g.event_object_schema = w.s and g.event_object_table = w.t \
    union all select 'open', 'view', cast(v.table_name as char), null from information_schema.view_routine_usage v join rel on v.table_schema = rel.s and v.table_name = rel.t \
    union all select 'open', 'hidden triggers', cast(w.t as char), null from w where not exists ( \
      select 1 from information_schema.user_privileges p where p.privilege_type = 'TRIGGER' and p.grantee = concat('''', substring_index(current_user(), '@', 1), '''@''', substring_index(current_user(), '@', -1), '''') \
      union all select 1 from information_schema.schema_privileges p where p.privilege_type = 'TRIGGER' and p.table_schema = w.s and p.grantee = concat('''', substring_index(current_user(), '@', 1), '''@''', substring_index(current_user(), '@', -1), '''') \
      union all select 1 from information_schema.table_privileges p where p.privilege_type = 'TRIGGER' and p.table_schema = w.s and p.table_name = w.t and p.grantee = concat('''', substring_index(current_user(), '@', 1), '''@''', substring_index(current_user(), '@', -1), '''')) \
    union all select 'open', 'hidden view', cast(rel.t as char), null from rel join information_schema.tables b on b.table_schema = rel.s and b.table_name = rel.t \
      where b.table_type = 'VIEW' and not exists (select 1 from information_schema.view_table_usage u where u.view_schema = rel.s and u.view_name = rel.t) \
    union all select 'name', k.code, k.field, k.name from ( \
      select 'ER_DUP_ENTRY' as code, 'key' as field, cast(concat(i.table_name, '.', i.index_name) as char) as name from information_schema.statistics i join w on i.table_schema = w.s and i.table_name = w.t where i.non_unique = 0 \
      union all select 'ER_DUP_ENTRY_WITH_KEY_NAME', 'key', cast(concat(i.table_name, '.', i.index_name) as char) from information_schema.statistics i join w on i.table_schema = w.s and i.table_name = w.t where i.non_unique = 0 \
      union all select 'ER_NO_REFERENCED_ROW_2', 'constraint', cast(c.constraint_name as char) from fk c join w on c.constraint_schema = w.s and c.table_name = w.t \
      union all select 'ER_NO_REFERENCED_ROW_2', 'table', cast(c.table_name as char) from fk c join w on c.constraint_schema = w.s and c.table_name = w.t \
      union all select 'ER_ROW_IS_REFERENCED_2', 'constraint', cast(c.constraint_name as char) from fk c join w on c.unique_constraint_schema = w.s and c.referenced_table_name = w.t where {cascades} \
      union all select 'ER_ROW_IS_REFERENCED_2', 'table', cast(c.table_name as char) from fk c join w on c.unique_constraint_schema = w.s and c.referenced_table_name = w.t where {cascades} \
      union all select 'ER_CHECK_CONSTRAINT_VIOLATED', 'constraint', cast(c.constraint_name as char) from information_schema.table_constraints c join w on c.table_schema = w.s and c.table_name = w.t where c.constraint_type = 'CHECK' \
      union all select n.code, 'column', cast(c.column_name as char) from information_schema.columns c join w on c.table_schema = w.s and c.table_name = w.t \
        cross join (select 'ER_BAD_NULL_ERROR' as code union all select 'ER_NO_DEFAULT_FOR_FIELD') n where c.is_nullable = 'NO' \
    ) k";

/// A string literal every MySQL session reads as written: a quote doubled. A name with a backslash
/// is left out, since a session reads one by its mode, and so is one with a `?`, since a host writes
/// a value at each `?` of a catalog query ([`unwritable`]).
fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Whether a name can't be written into a catalog query as a literal ([`literal`]).
pub(crate) fn unwritable(name: &str) -> bool {
    name.contains('\\') || name.contains('?')
}

pub(crate) fn list<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let literals: Vec<String> = names.map(literal).collect();
    if literals.is_empty() { "null".to_string() } else { literals.join(", ") }
}

/// [`ERRORS_QUERY`] for a statement of `kind` that reads and writes `tables`, where a row it writes
/// may change a key a foreign key refers to as `cascades` says, or `None` where it is neither a
/// query nor a write (a CALL), or writes what the parse cannot name (a table of another schema), or,
/// `by_schema`, reads a table named by its schema, which the catalog's walk does not start from.
fn request(kind: Option<StatementKind>, tables: &Tables, cascades: bool, by_schema: bool) -> Option<String> {
    let unqualified = |t: &String| t.rsplit('.').next().unwrap_or(t).to_string();
    let written: Vec<String> = tables.write.iter().map(unqualified).collect();
    let read: Vec<String> = tables.read.iter().map(unqualified).collect();
    if by_schema || (kind != Some(StatementKind::Select) && written.is_empty()) || written.iter().chain(&read).any(|t| unwritable(t)) {
        return None;
    }
    Some(walked(ERRORS_QUERY, &written, &read, cascades && !written.is_empty()))
}

/// Asks [`ERRORS_QUERY`] and [`VIEWS_QUERY`] in the statement's first round, beside its other needs,
/// since they wait on nothing but the parse: asked only once the analysis is done, they would take a
/// round of their own.
pub fn prefetch(kind: Option<StatementKind>, tables: &Tables, others: Option<&[(String, String)]>, cascades: bool, by_schema: bool, host: &Host) {
    if let Some(query) = request(kind, tables, cascades, by_schema) {
        let _ = host.query(&query, Vec::new(), Scope::Statement);
    }
    if let Some(others) = others {
        let _ = views(tables, others, host);
    }
}

/// The names each error the statement may raise can carry: `Some(None)` where it, or a view it
/// reads, may run a trigger, a stored function or a loadable one, or where [`request`] has no query
/// to ask.
pub fn errors(analysis: &Analysis, host: &Host) -> Lazy<Option<Errors>> {
    let (Some(tables), Some(does)) = (&analysis.tables, &analysis.does) else { return Some(None) };
    if !does.unlisted.is_empty() {
        return Some(None);
    }
    // The analysis says it reads a table named by its schema as capabilities whose tables are unknown.
    let by_schema = analysis.capabilities.as_ref().is_some_and(Capabilities::tables_unknown);
    let Some(query) = request(analysis.kind, tables, does.cascades, by_schema) else { return Some(None) };
    let Ok(rows) = host.query(&query, Vec::new(), Scope::Statement)? else { return Some(None) };
    Some(narrowed(&rows))
}

/// One row per view a read of, or a write through, the tables `{named}` of the session's database
/// and `{others}` of another reaches, through the views it reads in turn, Reylo Migrate's shadows
/// left out but the session's own, as [`WALK_QUERY`] leaves them out: its definition as the server
/// normalizes it, empty where this session may not read it, and how many tables and views
/// `information_schema` shows this session it reads, which leaves out each the session holds no
/// privilege on. `{others}` is a condition on a row of `information_schema.tables`, `false` where
/// the statement names no table of another schema.
pub(crate) const VIEWS_QUERY: &str = "with recursive r(s, t) as ( \
      select table_schema, table_name from information_schema.tables where (table_schema = database() and table_name in ({named})) or {others} \
      union select u.table_schema, u.table_name from information_schema.view_table_usage u join r on u.view_schema = r.s and u.view_name = r.t \
        where u.table_schema = database() or left(u.table_schema, 13) <> 'reylo_shadow_') \
    select cast(v.view_definition as char), (select count(*) from information_schema.view_table_usage c where c.view_schema = r.s and c.view_name = r.t) from r \
    join information_schema.views v on v.table_schema = r.s and v.table_name = r.t";

/// What each view the statement reads or writes through does, through the views it reads in turn
/// ([`VIEWS_QUERY`]): a view's WHERE runs for a write through it too, under WITH CHECK OPTION. Read
/// off its definition as the server normalizes it, which a session with the default `sql_mode`
/// reads as the server does, whatever schema the view is of: a stored function's name is written
/// quoted there, and a built-in's bare. `others` are the tables of another schema the statement
/// names, as `(schema, table)`. `Some(None)` where this session may not read a definition, or the
/// grammar refuses one, or the statement names a table by a name a catalog query can't hold, or a
/// view reads a table or a view `information_schema` hides from this session (a definer's view of
/// a schema the session's account holds no privilege on), whose tables and calls the walk can't
/// follow: the definition names each table and view it reads by its schema, which
/// `information_schema` lists one row for unless it hides it.
pub(crate) fn views(tables: &Tables, others: &[(String, String)], host: &Host) -> Lazy<Option<Vec<Does>>> {
    let mut named: Vec<&str> = tables.read.iter().chain(&tables.write).map(String::as_str).collect();
    named.sort_unstable();
    named.dedup();
    if named.iter().any(|t| t.contains('.') || unwritable(t)) || others.iter().any(|(s, t)| unwritable(s) || unwritable(t)) {
        return Some(None);
    }
    if named.is_empty() && others.is_empty() {
        return Some(Some(Vec::new()));
    }
    let others = match others {
        [] => "false".to_string(),
        pairs => format!("(table_schema, table_name) in ({})", pairs.iter().map(|(s, t)| format!("({}, {})", literal(s), literal(t))).collect::<Vec<_>>().join(", ")),
    };
    let query = VIEWS_QUERY.replace("{named}", &list(named.into_iter())).replace("{others}", &others);
    let Ok(rows) = host.query(&query, Vec::new(), Scope::Statement)? else { return Some(None) };
    let read = |row: &Vec<Value>| {
        let definition = row.first().and_then(Value::as_str).filter(|d| !d.is_empty())?;
        let shown = row.get(1).and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))?;
        let [statement] = <[_; 1]>::try_from(crate::mysql::parse_default(definition).ok()?).ok()?;
        let mut named = crate::mysql_params::sources(&statement);
        named.sort();
        named.dedup();
        if named.len() as u64 > shown {
            return None;
        }
        Some(crate::does::read(definition, syntax::mysql::Options::default())?.does(Some(StatementKind::Select)))
    };
    Some(rows.iter().map(read).collect())
}

/// What a statement that does `does` itself does through the views it reads as well ([`views`]):
/// a view's expressions run where the statement's do, its WHERE for a write through it and for
/// MySQL's planner, which evaluates what it can of them before it runs any. `None` where a view's
/// definition can't be read. Every read after the analysis (its errors, whether it writes nothing,
/// its capabilities) and the plan of a host take what it does from here.
pub(crate) fn through_views(does: Does, tables: &Tables, others: &[(String, String)], host: &Host) -> Lazy<Option<Does>> {
    let Some(views) = views(tables, others, host)? else { return Some(None) };
    let mut does = views.into_iter().fold(does, |mut does, view| {
        does.unlisted.extend(view.unlisted);
        does.locks |= view.locks;
        does.session |= view.session;
        does.external |= view.external;
        does
    });
    does.unlisted.sort();
    does.unlisted.dedup();
    Some(Some(does))
}

/// Whether the engine finds nothing in the statement that could write: a SELECT that runs only the
/// server's own code, as [`errors`] says, with no locking clause, no `INTO` and no variable
/// assigned, that calls none of the built-ins that leave state on the session or reach past it,
/// itself or through a view ([`through_views`]), and reads nothing of another schema by name.
pub fn read_only(analysis: &Analysis, _host: &Host) -> Lazy<bool> {
    let (Some(_), Some(does)) = (&analysis.tables, &analysis.does) else { return Some(false) };
    let quiet = does.unlisted.is_empty() && !does.locks && !does.session && !does.external;
    Some(analysis.kind == Some(StatementKind::Select) && analysis.errors.is_some() && quiet)
}

/// What [`ERRORS_QUERY`]'s rows say: nothing where one opens the statement.
fn narrowed(rows: &[Vec<Value>]) -> Option<Errors> {
    let text = |row: &[Value], k: usize| row.get(k).and_then(Value::as_str).map(str::to_string);
    let mut errors = Errors::default();
    for row in rows {
        match text(row, 0).as_deref() {
            Some("name") => {
                if let (Some(code), Some(field), Some(name)) = (text(row, 1), text(row, 2), text(row, 3)) {
                    errors.add(&code, &field, &name);
                }
            }
            _ => return None,
        }
    }
    Some(errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_error_is_never_narrowed() {
        let tables = Tables { write: vec!["events".to_string()], ..Default::default() };
        let query = request(Some(StatementKind::Insert), &tables, false, false).unwrap();
        for code in ["ER_WARN_DATA_OUT_OF_RANGE", "WARN_DATA_TRUNCATED", "ER_TRUNCATED_WRONG_VALUE", "ER_TRUNCATED_WRONG_VALUE_FOR_FIELD", "ER_DATA_TOO_LONG"] {
            assert!(!query.contains(code), "{code}");
        }
    }

    #[test]
    fn a_statement_that_reads_a_table_named_by_its_schema_is_not_narrowed() {
        let tables = Tables { read: vec!["users".to_string()], ..Default::default() };
        assert!(request(Some(StatementKind::Select), &tables, true, true).is_none());
        assert!(request(Some(StatementKind::Select), &tables, true, false).is_some());
    }

    #[test]
    fn every_table_the_walk_reaches_is_joined_by_its_schema_and_its_name() {
        let query = request(Some(StatementKind::Delete), &Tables { write: vec!["users".to_string()], ..Default::default() }, true, false).unwrap();
        assert_eq!(joined_by_name_alone(&query), Vec::<String>::new());
        assert_eq!(joined_by_name_alone(VIEWS_QUERY), Vec::<String>::new());
    }
}

/// Each join on a table [`walk`] reaches (`w`, `r`, `rel`) in `query` whose condition does not
/// name the table's schema, which would read a table of another schema as the session's table of
/// the same name.
#[cfg(test)]
pub(crate) fn joined_by_name_alone(query: &str) -> Vec<String> {
    let mut alone = Vec::new();
    let mut joins = 0;
    for walked in ["w", "r", "rel"] {
        for (at, _) in query.match_indices(&format!(" join {walked} on ")) {
            let on = &query[at..];
            let end = [" where ", " union", " cross ", ")"].iter().filter_map(|e| on.find(e)).min().unwrap_or(on.len());
            joins += 1;
            if !on[..end].contains(&format!("{walked}.s ")) {
                alone.push(on[..end].to_string());
            }
        }
    }
    assert!(joins > 0, "no join on a walked table");
    alone
}
