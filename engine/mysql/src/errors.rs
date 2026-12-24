//! The errors a MySQL statement may raise, where it runs only the server's own code
//! ([`reylo_engine_core::errors`]): no trigger fires on a table it writes, and it calls only the
//! server's built-ins, itself and through a view it reads ([`crate::does`]). Its errors then name
//! only the keys, foreign keys, checks and NOT NULL columns of the tables it writes, which is what
//! the run time reads from a MySQL message (src/query-error.ts). A value that does not fit names its
//! column, which may be one the statement makes itself, so that column is never narrowed.

use reylo_engine_core::types::{Access, Capabilities, StatementKind};
use crate::host::Host;
use reylo_engine_core::api::{Analysis, Scope};
use reylo_engine_core::errors::{Does, Errors};
use reylo_engine_core::fresh::Tables;
use reylo_engine_core::host::Lazy;
use serde_json::Value;
use std::collections::HashSet;

/// What a statement reaches through the catalog, each table by its schema and its name, so that an
/// edge that leaves the session's database (a foreign key to or from a table of another schema, a
/// view of one) reaches that table, and never one of the same name in the session's database.
/// `{written}` and `{read}` are lists of string literals, the tables of the session's database the
/// statement writes and reads; `{others}` a condition on a row of `information_schema.tables`, the
/// tables of another schema it names, `false` where it names none; and `{cascades}` whether a row it
/// writes may change a key another table's foreign key refers to. `w` is what a write reaches: the
/// written tables, a view's tables, and, where `{cascades}`, the tables a foreign key's action writes
/// in turn. `r` is what a read reaches: the read tables and a view's. `fk` and `vt` are the foreign
/// keys and the views' tables it follows, those of Reylo Migrate's shadows left out but the session's
/// own, as the schema's fingerprint leaves them out ([`crate::schema_fingerprint`]): a shadow is made
/// and dropped by each migration check, and no statement names one. `information_schema` lists only
/// what the session's account may see, so a foreign key of a schema the account holds no privilege on
/// is none the walk follows: a view's tables it hides are caught by [`views`], a foreign key's are
/// not, since nothing the account may read lists the foreign keys that refer to a table.
///
/// The errors a statement may raise, the tables it may touch and what its views do are all read off
/// its rows, so that they are of the same tables:
///
/// - `('open', why, name)` for each trigger that may run, for each written table whose triggers the
///   session cannot see (it holds no TRIGGER privilege there, and `information_schema` shows a
///   table's triggers only to one that does) and for each view that calls a stored function;
/// - `('name', code, field, name)` for each name an error may carry: of every table reached, whichever
///   schema it is in, since a MySQL message names a key, a constraint, a table and a column without
///   its schema;
/// - `('table', schema.table, access)` for each table reached, with the most the statement may do to
///   its rows (2 writes, 1 locks, 0 reads). A write locks the rows a foreign key checks, in the table
///   the key refers to and, where `{cascades}`, in the tables that refer to it;
/// - `('view', definition, shown)` for each view reached: its definition as the server normalizes it,
///   empty where this session may not read it, and how many tables and views `information_schema`
///   shows this session it reads, which leaves out each the session holds no privilege on.
pub(crate) const REACH_QUERY: &str = "with recursive \
    fk as (select constraint_schema, constraint_name, table_name, unique_constraint_schema, referenced_table_name, update_rule, delete_rule from information_schema.referential_constraints \
      where (constraint_schema = database() or left(constraint_schema, 13) <> 'reylo_shadow_') and (unique_constraint_schema = database() or left(unique_constraint_schema, 13) <> 'reylo_shadow_')), \
    vt as (select view_schema, view_name, table_schema, table_name from information_schema.view_table_usage \
      where (view_schema = database() or left(view_schema, 13) <> 'reylo_shadow_') and (table_schema = database() or left(table_schema, 13) <> 'reylo_shadow_')), \
    w(s, t) as ( \
      select table_schema, table_name from information_schema.tables where table_schema = database() and table_name in ({written}) \
      union select u.table_schema, u.table_name from vt u join w on u.view_schema = w.s and u.view_name = w.t \
      union select f.constraint_schema, f.table_name from fk f join w on f.unique_constraint_schema = w.s and f.referenced_table_name = w.t \
        where {cascades} and (f.delete_rule in ('CASCADE', 'SET NULL', 'SET DEFAULT') or f.update_rule in ('CASCADE', 'SET NULL', 'SET DEFAULT'))), \
    r(s, t) as (select table_schema, table_name from information_schema.tables where (table_schema = database() and table_name in ({read})) or {others} \
      union select u.table_schema, u.table_name from vt u join r on u.view_schema = r.s and u.view_name = r.t), \
    rel(s, t) as (select s, t from w union select s, t from r), \
    reached(s, t, access) as ( \
      select s, t, 2 from w \
      union all select c.unique_constraint_schema, c.referenced_table_name, 1 from fk c join w on c.constraint_schema = w.s and c.table_name = w.t \
      union all select c.constraint_schema, c.table_name, 1 from fk c join w on c.unique_constraint_schema = w.s and c.referenced_table_name = w.t where {cascades} \
      union all select s, t, 0 from r) \
    select 'open' as kind, 'trigger' as code, cast(g.trigger_name as char) as field, cast(null as char) as name from information_schema.triggers g join w on g.event_object_schema = w.s and g.event_object_table = w.t \
    union all select 'open', 'view', cast(v.table_name as char), null from information_schema.view_routine_usage v join rel on v.table_schema = rel.s and v.table_name = rel.t \
    union all select 'open', 'hidden triggers', cast(w.t as char), null from w where not exists ( \
      select 1 from information_schema.user_privileges p where p.privilege_type = 'TRIGGER' and p.grantee = concat('''', substring_index(current_user(), '@', 1), '''@''', substring_index(current_user(), '@', -1), '''') \
      union all select 1 from information_schema.schema_privileges p where p.privilege_type = 'TRIGGER' and p.table_schema = w.s and p.grantee = concat('''', substring_index(current_user(), '@', 1), '''@''', substring_index(current_user(), '@', -1), '''') \
      union all select 1 from information_schema.table_privileges p where p.privilege_type = 'TRIGGER' and p.table_schema = w.s and p.table_name = w.t and p.grantee = concat('''', substring_index(current_user(), '@', 1), '''@''', substring_index(current_user(), '@', -1), '''')) \
    union all select 'table', cast(concat(s, '.', t) as char), cast(max(access) as char), null from reached group by s, t \
    union all select 'view', cast(v.view_definition as char), cast((select count(*) from information_schema.view_table_usage c where c.view_schema = rel.s and c.view_name = rel.t) as char), null \
      from rel join information_schema.views v on v.table_schema = rel.s and v.table_name = rel.t \
    union all select 'name', k.code, k.field, k.name from ( \
      select 'ER_DUP_ENTRY' as code, 'key' as field, cast(concat(i.table_name, '.', i.index_name) as char) as name from information_schema.statistics i join w on i.table_schema = w.s and i.table_name = w.t where i.non_unique = 0 \
      union all select 'ER_DUP_ENTRY_WITH_KEY_NAME', 'key', cast(concat(i.table_name, '.', i.index_name) as char) from information_schema.statistics i join w on i.table_schema = w.s and i.table_name = w.t where i.non_unique = 0 \
      union all select 'ER_NO_REFERENCED_ROW_2', 'constraint', cast(c.constraint_name as char) from fk c join w on c.constraint_schema = w.s and c.table_name = w.t \
      union all select 'ER_NO_REFERENCED_ROW_2', 'table', cast(c.table_name as char) from fk c join w on c.constraint_schema = w.s and c.table_name = w.t \
      union all select 'ER_ROW_IS_REFERENCED_2', 'constraint', cast(c.constraint_name as char) from fk c join w on c.unique_constraint_schema = w.s and c.referenced_table_name = w.t where {cascades} \
      union all select 'ER_ROW_IS_REFERENCED_2', 'table', cast(c.table_name as char) from fk c join w on c.unique_constraint_schema = w.s and c.referenced_table_name = w.t where {cascades} \
      union all select 'ER_CHECK_CONSTRAINT_VIOLATED', 'constraint', cast(c.constraint_name as char) from information_schema.table_constraints c join w on c.table_schema = w.s and c.table_name = w.t where c.constraint_type = 'CHECK' \
      union all select n.code, 'column', cast(c.column_name as char) from information_schema.columns c join w on c.table_schema = w.s and c.table_name = w.t \
        cross join (select 'ER_BAD_NULL_ERROR' as code union all select 'ER_NO_DEFAULT_FOR_FIELD') n where c.is_nullable = _utf8mb4'NO' \
    ) k";

/// A string literal every MySQL session reads as written: a quote doubled. A name with a backslash
/// is left out, since a session reads one by its mode, and so is one with a `?`, since a host writes
/// a value at each `?` of a catalog query ([`unwritable`]).
fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Whether a name can't be written into a catalog query as a literal ([`literal`]).
fn unwritable(name: &str) -> bool {
    name.contains('\\') || name.contains('?')
}

fn list(names: &[String]) -> String {
    let literals: Vec<String> = names.iter().map(|name| literal(name)).collect();
    if literals.is_empty() { "null".to_string() } else { literals.join(", ") }
}

/// [`REACH_QUERY`] for a statement that reads and writes `tables` of the session's database and
/// `others`, tables of another schema as `(schema, table)`, where a row it writes may change a key a
/// foreign key refers to as `cascades` says.
fn request(tables: &Tables, others: &[(String, String)], cascades: bool) -> String {
    let others = match others {
        [] => "false".to_string(),
        pairs => format!("(table_schema, table_name) in ({})", pairs.iter().map(|(s, t)| format!("({}, {})", literal(s), literal(t))).collect::<Vec<_>>().join(", ")),
    };
    REACH_QUERY.replace("{written}", &list(&tables.write)).replace("{read}", &list(&tables.read)).replace("{others}", &others).replace("{cascades}", if cascades && !tables.write.is_empty() { "true" } else { "false" })
}

/// What a statement reaches through the catalog.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Reach {
    /// Whether code the engine does not read may run: a trigger, or a stored function a view calls.
    open: bool,
    /// The names an error may carry.
    names: Errors,
    /// Each table, as `schema.table`, with the most the statement may do to its rows.
    pub(crate) tables: Vec<(String, Access)>,
    /// Each view's definition, and how many tables and views the session is shown that it reads.
    views: Vec<(String, usize)>,
}

impl Reach {
    /// What [`REACH_QUERY`]'s rows say.
    fn of(rows: &[Vec<Value>]) -> Reach {
        let mut reach = Reach::default();
        for row in rows {
            let text = |at: usize| row.get(at).and_then(Value::as_str).unwrap_or_default();
            match text(0) {
                "name" => reach.names.add(text(1), text(2), text(3)),
                "table" => reach.tables.push((text(1).to_string(), match text(2) {
                    "2" => Access::Write,
                    "1" => Access::Readlock,
                    _ => Access::Read,
                })),
                "view" => reach.views.push((text(1).to_string(), text(2).parse().unwrap_or(0))),
                _ => reach.open = true,
            }
        }
        reach
    }
}

/// What a statement that reads and writes `tables` and `others` reaches ([`request`]), off the tables
/// it names where it only reads ([`read`]): `Some(None)` where it names a table by a name a catalog
/// query can't hold.
pub(crate) fn reach(tables: &Tables, others: &[(String, String)], cascades: bool, host: &Host) -> Lazy<Option<Reach>> {
    if tables.read.iter().chain(&tables.write).any(|t| t.contains('.') || unwritable(t)) || others.iter().any(|(s, t)| unwritable(s) || unwritable(t)) {
        return Some(None);
    }
    if tables.write.is_empty() && others.is_empty() {
        if let Some(reach) = read(&tables.read, host)? {
            return Some(Some(reach));
        }
    }
    Some(host.rows(&request(tables, others, cascades), Vec::new(), Scope::Statement)?.ok().map(|rows| Reach::of(&rows)))
}

/// What a statement that only reads these tables of the session's database reaches, off what the
/// catalog says of each, and of what the views among them read in turn ([`crate::mysql_tables`]):
/// none where that wasn't read, or a view reads a table of another schema.
fn read(tables: &[String], host: &Host) -> Lazy<Option<Reach>> {
    let mut found = crate::mysql_tables::of(host, tables)?;
    let mut reach = Reach { tables: found.iter().map(|table| (format!("{}.{}", table.schema, table.name), Access::Read)).collect(), ..Reach::default() };
    // A view names a table as a prepare does, in lower case where the catalog need not be.
    let mut seen: HashSet<String> = tables.iter().chain(found.iter().map(|table| &table.origin)).cloned().collect();
    loop {
        if !found.all_read() {
            return Some(None);
        }
        let mut names = Vec::new();
        for view in found.iter().filter(|table| table.is_view()) {
            reach.open |= view.calls;
            reach.views.push((view.definition.clone().unwrap_or_default(), view.reads.len()));
            for read in &view.reads {
                if read.schema != view.schema {
                    return Some(None);
                }
                if seen.insert(read.table.clone()) {
                    reach.tables.push((format!("{}.{}", read.schema, read.table), Access::Read));
                    names.push(read.table.clone());
                }
            }
        }
        if names.is_empty() {
            return Some(Some(reach));
        }
        found = crate::mysql_tables::of(host, &names)?;
    }
}

/// The names each error the statement may raise can carry: `Some(None)` where it, or a view it
/// reads, may run a trigger, a stored function or a loadable one, where it is neither a query nor a
/// write (a CALL), or writes what the parse cannot name (a table of another schema), or reads a table
/// named by its schema, which the walk does not start from.
pub fn errors(analysis: &Analysis, host: &Host) -> Lazy<Option<Errors>> {
    let (Some(tables), Some(does)) = (&analysis.tables, &analysis.does) else { return Some(None) };
    // The analysis says it reads a table named by its schema as capabilities whose tables are unknown.
    let by_schema = analysis.capabilities.as_ref().is_some_and(Capabilities::tables_unknown);
    if !does.unlisted.is_empty() || by_schema || analysis.kind != Some(StatementKind::Select) && tables.write.is_empty() {
        return Some(None);
    }
    Some(reach(tables, &[], does.cascades, host)?.filter(|reach| !reach.open).map(|reach| reach.names))
}

/// What each view the statement reads or writes through does, through the views it reads in turn
/// ([`Reach::views`]): a view's WHERE runs for a write through it too, under WITH CHECK OPTION. Read
/// off its definition as the server normalizes it, which a session with the default `sql_mode`
/// reads as the server does, whatever schema the view is of: a stored function's name is written
/// quoted there, and a built-in's bare. `None` where this session may not read a definition, or the
/// grammar refuses one, or a view reads a table or a view `information_schema` hides from this
/// session (a definer's view of a schema the session's account holds no privilege on), whose tables
/// and calls the walk can't follow: the definition names each table and view it reads
/// ([`crate::does::tables_named`]), which `information_schema` lists one row for unless it hides it.
fn views(reach: &Reach) -> Option<Vec<Does>> {
    let read = |(definition, shown): &(String, usize)| {
        if definition.is_empty() || crate::does::tables_named(definition)? > *shown {
            return None;
        }
        Some(crate::does::read(definition, syntax::mysql::Options::default())?.does(Some(StatementKind::Select)))
    };
    reach.views.iter().map(read).collect()
}

/// What a statement that does `does` itself does through the views it reads as well ([`views`]):
/// a view's expressions run where the statement's do, its WHERE for a write through it and for
/// MySQL's planner, which evaluates what it can of them before it runs any. `None` where a view's
/// definition can't be read. Every read after the analysis (its errors, whether it writes nothing,
/// its capabilities) and the plan of a host take what it does from here.
pub(crate) fn through_views(does: Does, tables: &Tables, others: &[(String, String)], host: &Host) -> Lazy<Option<Does>> {
    let Some(views) = reach(tables, others, does.cascades, host)?.as_ref().and_then(views) else { return Some(None) };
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mysql_tables::fixture::{answer, table, Document};
    use serde_json::json;

    /// What a statement that reads `names` reaches, off the catalog's word of each.
    fn reached(names: &[&str], tables: &[Document]) -> Option<Reach> {
        let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        let mut answers = crate::api::Answers::new();
        loop {
            let host = Host::new(&answers);
            if let Some(reach) = read(&names, &host) {
                return reach;
            }
            for need in host.needs() {
                let reylo_engine_core::api::Need::Query { id, params, .. } = need else { panic!("{need:?}") };
                answers.insert(id, serde_json::from_value(json!({ "rows": answer(tables, &params, false) })).unwrap());
            }
        }
    }

    #[test]
    fn a_read_reaches_the_tables_it_names_and_what_their_views_read() {
        let tables = [
            table("users", &[("id", "int")]),
            table("active", &[("id", "int")]).view("select 1", &["users"]),
            table("named", &[("id", "int")]).view("select 2", &["active", "orgs"]).calling(),
            table("far", &[("id", "int")]).view("select 3", &["users"]).beyond("other", "users"),
            table("over", &[("id", "int")]).view("select 4", &["far"]),
        ];
        let reach = |open: bool, tables: &[&str], views: &[(&str, usize)]| {
            Some(Reach { open, tables: tables.iter().map(|table| (table.to_string(), Access::Read)).collect(), views: views.iter().map(|(view, reads)| (view.to_string(), *reads)).collect(), ..Reach::default() })
        };
        assert_eq!(reached(&["users", "missing"], &tables), reach(false, &["app.users"], &[]));
        // A table the session may not read is named by the view alone.
        assert_eq!(reached(&["named"], &tables), reach(true, &["app.named", "app.orgs", "app.active", "app.users"], &[("select 2", 2), ("select 1", 1)]));
        // Under lower_case_table_names 2 a view reads `Users` as `users`, which is one table.
        let folded = [table("Users", &[("id", "int")]).folded(), table("active", &[("id", "int")]).view("select 1", &["users"])];
        assert_eq!(reached(&["Users", "active"], &folded), reach(false, &["app.Users", "app.active"], &[("select 1", 1)]));
        // Through any view, a table of another schema is the walk's to follow, and so is a document
        // the server wrote as NULL.
        assert_eq!((reached(&["far"], &tables), reached(&["users", "over"], &tables)), (None, None));
        let mut unread = crate::api::Answers::new();
        unread.insert(format!("query:{}|[\"users\"]", crate::mysql_tables::TABLE_QUERY), serde_json::from_value(json!({ "rows": [[null]] })).unwrap());
        assert_eq!(read(&["users".to_string()], &Host::new(&unread)), Some(None));
    }

    /// The walk starts from the session's own database, so what a table named by its schema does is
    /// not in it.
    #[test]
    fn a_statement_that_reads_a_table_named_by_its_schema_is_not_narrowed() {
        let answers = crate::api::Answers::new();
        let mut analysis = crate::analysis::bare_of("select 1", crate::dialect::Dialect::Mysql, Vec::new());
        (analysis.kind, analysis.tables, analysis.does) = (Some(StatementKind::Select), Some(Tables::default()), Some(Does::default()));
        assert_eq!(errors(&analysis, &Host::new(&answers)), Some(Some(Errors::default())));
        analysis.capabilities = Some(crate::capabilities::by_schema());
        assert_eq!(errors(&analysis, &Host::new(&answers)), Some(None));
    }

    #[test]
    fn a_value_error_is_never_narrowed() {
        for code in ["ER_WARN_DATA_OUT_OF_RANGE", "WARN_DATA_TRUNCATED", "ER_TRUNCATED_WRONG_VALUE", "ER_TRUNCATED_WRONG_VALUE_FOR_FIELD", "ER_DATA_TOO_LONG"] {
            assert!(!REACH_QUERY.contains(code), "{code}");
        }
    }

    #[test]
    fn every_table_the_walk_reaches_is_joined_by_its_schema_and_its_name() {
        assert_eq!(joined_by_name_alone(REACH_QUERY), Vec::<String>::new());
        let written = Tables { write: vec!["users".to_string()], ..Default::default() };
        assert!(!request(&written, &[("app".to_string(), "posts".to_string())], true).contains('{'));
    }

    /// Each join on a table the walk reaches (`w`, `r`, `rel`) in `query` whose condition does not
    /// name the table's schema, which would read a table of another schema as the session's table of
    /// the same name.
    fn joined_by_name_alone(query: &str) -> Vec<String> {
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
}
