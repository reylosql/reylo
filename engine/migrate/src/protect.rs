//! A database marked protected: one that holds a table named `__protected`. The development commands
//! refuse it, and a deploy refuses a migration that drops a table or a column its file doesn't say it
//! loses. The mark is the table's being there, in any schema, so that any tool can read it and nothing
//! has to parse it; a row's `note` is for the person who meets the refusal.

use crate::commands::{folded, name_changes, name_parts, rows_carried};
use crate::db::Db;
use crate::{Dialect, Error};
use reylo_engine_core::history::PROTECTED_TABLE;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// The mark on a protected database.
pub(crate) struct Mark {
    /// Its table's first note, on one line.
    pub note: Option<String>,
}

/// The mark `db` holds, or None where it isn't protected.
pub(crate) async fn mark(db: &mut Db) -> Result<Option<Mark>, Error> {
    let sql = match db.dialect() {
        // In whatever schema, one the project's `migrate.exclude` names among them: it marks the database.
        Dialect::Postgres => format!("select format('%I.%I', n.nspname, c.relname) as t from pg_class c join pg_namespace n on n.oid = c.relnamespace where c.relname = '{PROTECTED_TABLE}' and c.relkind in ('r', 'p') and n.nspname not like 'pg\\_temp%' order by c.oid"),
        Dialect::Mysql => format!("select table_name as t from information_schema.tables where table_schema = database() and table_name = '{PROTECTED_TABLE}' and table_type = 'BASE TABLE'"),
        Dialect::Sqlite => format!("select name as t from sqlite_schema where type = 'table' and lower(name) = '{PROTECTED_TABLE}'"),
        Dialect::Sqlserver => format!("select quotename(schema_name(schema_id)) + '.' + quotename(name) as t from sys.tables where name = '{PROTECTED_TABLE}' order by object_id"),
    };
    let rows = db.rows(&sql).await?;
    let Some(table) = rows.first().map(|r| r.text("t").to_string()) else { return Ok(None) };
    // A table made by hand may have no such column, and a role may not read it: neither unmarks it.
    let note = db.rows(&format!("select note from {table}")).await.ok().and_then(|rows| rows.first().map(|r| r.text("note").to_string()));
    let note = note.map(|n| n.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty());
    Ok(Some(Mark { note }))
}

/// The statement that makes the mark's table, named `table`. Its one column is its key, since a server
/// may refuse a table with none (MySQL's `sql_require_primary_key`).
pub(crate) fn ddl(d: Dialect, table: &str) -> String {
    let text = match d {
        Dialect::Postgres | Dialect::Sqlite => "text not null",
        Dialect::Mysql => "varchar(255) not null",
        Dialect::Sqlserver => "nvarchar(255) not null",
    };
    format!("create table {table} (note {text} primary key)")
}

/// A table a database holds, by what a drop is told by.
pub(crate) struct Table {
    /// What stays the same as it is renamed: Postgres's oid, SQL Server's object id. Elsewhere, its name.
    id: String,
    schema: String,
    name: String,
    /// Whether its name alone means it, on this connection.
    bare: bool,
    /// The tables whose drop it goes with: the one it is a partition of or inherits from, or keeps the
    /// history of.
    parents: Vec<String>,
    columns: Vec<Column>,
}

struct Column {
    id: String,
    name: String,
    /// Whether it holds values: not a generated column's, which its expression gives again.
    stored: bool,
    /// Whether it is a parent's column too, whose drop there drops it here.
    inherited: bool,
}

/// Whether what a migration drops is read off the catalog within its own transaction, before it
/// commits, so that it is seen whatever dropped it. MySQL commits a drop as it runs and Aurora DSQL
/// runs each statement in a transaction of its own, so there the statements alone say it, before they
/// run ([`reads_first`]).
pub(crate) fn asks_after(db: &Db) -> bool {
    db.dialect() != Dialect::Mysql && !db.is_dsql()
}

/// Whether a migration's statements are read before it runs, since the catalog would be asked too
/// late: on MySQL and Aurora DSQL, and on SQL Server for a file outside a transaction, or one that may
/// end the run's own, whose statements need no semicolon between them.
pub(crate) fn reads_first(db: &Db, sql: &str) -> bool {
    let d = db.dialect();
    !asks_after(db) || (d == Dialect::Sqlserver && (crate::sql::runs_alone(sql, d) || crate::sql::tokenize(sql, d).iter().any(|t| matches!(t.upper().as_str(), "COMMIT" | "ROLLBACK"))))
}

/// Whether the database names a table and a column by an id a rename keeps, so that the catalog alone
/// says what is gone. By SQLite's names alone, a rename looks like a drop, and a table dropped and made
/// again like one left alone, so there the statements are read too.
fn keeps_ids(d: Dialect) -> bool {
    matches!(d, Dialect::Postgres | Dialect::Sqlserver)
}

/// The tables `db` holds, but those a migration tool or an extension keeps. The mark is among them:
/// a migration that takes it off says so.
pub(crate) async fn stored(db: &mut Db) -> Result<Vec<Table>, Error> {
    let column = match db.dialect() {
        Dialect::Postgres => "c.relname",
        Dialect::Mysql => "t.table_name",
        Dialect::Sqlite => "name",
        Dialect::Sqlserver => "t.name",
    };
    let kept = format!("({} or lower({column}) = '{PROTECTED_TABLE}')", crate::catalog::not_history(column));
    let rows = match db.dialect() {
        Dialect::Postgres => {
            db.rows(&format!(
                "select c.oid::text as id, n.nspname as s, c.relname as t, pg_table_is_visible(c.oid)::text as bare,
                   (select string_agg(i.inhparent::text, ',') from pg_inherits i where i.inhrelid = c.oid) as parents,
                   a.attnum::text as cid, a.attname as c, (a.attgenerated = '')::text as own, (a.attinhcount > 0)::text as inherited
                 from pg_class c join pg_namespace n on n.oid = c.relnamespace left join pg_attribute a on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped
                 where c.relkind in ('r', 'p') and n.nspname not in ('pg_catalog', 'information_schema') and n.nspname not like 'pg\\_temp%' and {kept} and {} order by n.nspname, c.relname, a.attnum",
                crate::catalog::not_extension("pg_class", "c")
            ))
            .await?
        }
        Dialect::Mysql => {
            db.rows(&format!(
                "select t.table_name as id, t.table_schema as s, t.table_name as t, 'true' as bare, null as parents, c.column_name as cid, c.column_name as c, case when coalesce(c.generation_expression, '') = '' then 'true' else 'false' end as own, 'false' as inherited
                 from information_schema.tables t join information_schema.columns c on c.table_schema = t.table_schema and c.table_name = t.table_name
                 where t.table_schema = database() and t.table_type = 'BASE TABLE' and {kept} order by t.table_name, c.ordinal_position"
            ))
            .await?
        }
        Dialect::Sqlserver => {
            db.rows(&format!(
                "select cast(t.object_id as varchar(20)) as id, s.name as s, t.name as t, case when s.name = schema_name() then 'true' else 'false' end as bare, cast(m.object_id as varchar(20)) as parents,
                   cast(c.column_id as varchar(20)) as cid, c.name as c, case when c.is_computed = 1 then 'false' else 'true' end as own, case when m.object_id is null then 'false' else 'true' end as inherited
                 from sys.tables t join sys.schemas s on s.schema_id = t.schema_id join sys.columns c on c.object_id = t.object_id left join sys.tables m on m.history_table_id = t.object_id
                 where t.is_ms_shipped = 0 and {kept} order by s.name, t.name, c.column_id"
            ))
            .await?
        }
        // A virtual table's shadow tables go with it, and one whose rows are another table's (`content=`)
        // holds none of its own.
        Dialect::Sqlite => {
            static ELSEWHERE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)[(,]\s*content\s*=\s*['"`\[]?\w"#).expect("a valid pattern"));
            let tables = db.rows(&format!("select name, type, (select sql from sqlite_schema s where s.type = 'table' and s.name = l.name) as sql from pragma_table_list l where schema = 'main' and type in ('table', 'virtual') and name not like 'sqlite\\_%' escape '\\' and {kept} order by name")).await?;
            let mut out = Vec::new();
            for r in tables.iter().filter(|r| r.text("type") != "virtual" || !ELSEWHERE.is_match(r.text("sql"))) {
                let name = r.text("name").to_string();
                let columns = db.rows(&format!("select name, hidden from pragma_table_xinfo({})", crate::db::literal(&name))).await?;
                let columns = columns.iter().map(|r| Column { id: r.text("name").into(), name: r.text("name").into(), stored: r.text("hidden") == "0", inherited: false }).collect();
                out.push(Table { id: name.clone(), schema: "main".into(), name, bare: true, parents: vec![], columns });
            }
            return Ok(out);
        }
    };
    let mut out: Vec<Table> = Vec::new();
    for r in &rows {
        if out.last().is_none_or(|t| t.id != r.text("id")) {
            let parents = r.get("parents").map(|p| p.split(',').map(String::from).collect()).unwrap_or_default();
            out.push(Table { id: r.text("id").into(), schema: r.text("s").into(), name: r.text("t").into(), bare: r.flag("bare"), parents, columns: vec![] });
        }
        if let (Some(table), Some(id)) = (out.last_mut(), r.get("cid")) {
            table.columns.push(Column { id: id.into(), name: r.text("c").into(), stored: r.flag("own"), inherited: r.flag("inherited") });
        }
    }
    Ok(out)
}

/// A table dropped, or a column of one, as an index into the tables and a name.
type Drop = (usize, Option<String>);

/// What the catalog no longer has of `before`, by its ids.
fn gone(before: &[Table], after: &[Table]) -> Vec<Drop> {
    let after: BTreeMap<&str, BTreeSet<&str>> = after.iter().map(|t| (t.id.as_str(), t.columns.iter().map(|c| c.id.as_str()).collect())).collect();
    let missing = |t: &Table, c: &Column| after.get(t.id.as_str()).is_some_and(|now| !now.contains(c.id.as_str()));
    let parents = |t: &Table| before.iter().filter(|p| t.parents.contains(&p.id)).collect::<Vec<_>>();
    let mut out = Vec::new();
    for (i, t) in before.iter().enumerate() {
        if !after.contains_key(t.id.as_str()) {
            // One that goes with its parent is the parent's drop.
            if !parents(t).iter().any(|p| !after.contains_key(p.id.as_str())) {
                out.push((i, None));
            }
            continue;
        }
        for c in t.columns.iter().filter(|c| c.stored && missing(t, c)) {
            // So is a column its parent lost; but one of a table detached first is its own.
            if !(c.inherited && parents(t).iter().any(|p| !after.contains_key(p.id.as_str()) || p.columns.iter().any(|o| o.name == c.name && missing(p, o)))) {
                out.push((i, Some(c.name.clone())));
            }
        }
    }
    out
}

/// What the statements of `sql` drop of `before`, each name followed through the renames ahead of it:
/// a table the migration made itself is none of the database's. Where `after` is what the catalog holds
/// once they ran, what they don't account for there is dropped too, however they say it.
fn read(sql: &str, d: Dialect, before: &[Table], after: Option<&[Table]>) -> Vec<Drop> {
    // Each table by the name it has now, and each of its columns by its name now and the one it had.
    let mut now: Vec<(String, usize, BTreeMap<String, String>)> = before.iter().enumerate().map(|(i, t)| (folded(&t.name, d), i, t.columns.iter().filter(|c| c.stored).map(|c| (folded(&c.name, d), c.name.clone())).collect())).collect();
    let mut out = Vec::new();
    for change in name_changes(&apart(sql, d), d) {
        let (schema, name) = (change.table.0.map(|s| folded(&s, d)), folded(&change.table.1, d));
        let is = |(n, i, _): &(String, usize, _)| *n == name && schema.as_ref().is_none_or(|s| *s == folded(&before[*i].schema, d));
        let Some(at) = now.iter().position(|t| is(t) && (schema.is_some() || before[t.1].bare)).or_else(|| now.iter().position(is)) else { continue };
        match (change.column.map(|c| folded(&c, d)), change.new) {
            (None, Some(new)) => now[at].0 = folded(&new, d),
            (None, None) => out.push((now.remove(at).1, None)),
            (Some(column), new) => {
                let Some(had) = now[at].2.remove(&column) else { continue };
                match new {
                    Some(new) => drop(now[at].2.insert(folded(&new, d), had)),
                    None => out.push((now[at].1, Some(had))),
                }
            }
        }
    }
    let Some(after) = after else { return out };
    for (name, i, columns) in now {
        match after.iter().find(|t| folded(&t.name, d) == name) {
            None => out.push((i, None)),
            Some(t) => out.extend(columns.into_iter().filter(|(c, _)| !t.columns.iter().any(|o| folded(&o.name, d) == *c)).map(|(_, had)| (i, Some(had)))),
        }
    }
    out
}

/// `sql` with a semicolon before each `drop table` and `alter table` on SQL Server, whose statements
/// need none between them.
fn apart(sql: &str, d: Dialect) -> String {
    if d != Dialect::Sqlserver {
        return sql.to_string();
    }
    let (mut out, mut from) = (String::new(), 0);
    for pair in crate::sql::tokenize(sql, d).windows(2).filter(|w| matches!(w[0].upper().as_str(), "DROP" | "ALTER") && w[1].upper() == "TABLE") {
        out.push_str(&sql[from..pair[0].start]);
        out.push_str(";\n");
        from = pair[0].start;
    }
    out + &sql[from..]
}

/// What a migration drops that `texts`, its own file and those written with it, don't say it loses,
/// each as `table users` or `column users.nick`: `before` is what the database held, and `after`,
/// where it [is asked](asks_after), what it holds once the migration has run. A table whose rows its
/// statements copy whole into another, as SQLite changes one, is dropped but for what the copy leaves out.
pub(crate) fn unstated(sql: &str, d: Dialect, before: &[Table], after: Option<&[Table]>, texts: &[String]) -> Vec<String> {
    let dropped = match after {
        Some(after) if keeps_ids(d) => gone(before, after),
        after => read(sql, d, before, after),
    };
    if dropped.is_empty() {
        return vec![];
    }
    let whole = |t: &Table| format!("{}.{}", folded(&t.schema, d), folded(&t.name, d));
    let named = |t: &Table, name: &str| name == whole(t) || (t.bare && name == folded(&t.name, d));
    // Each table's columns that a copy the database ends with holds: one dropped since, or temporary, holds none.
    let copies: Vec<(String, Vec<String>)> = rows_carried(sql, d).map_or(vec![], |c| {
        let held = |by: &str, columns: Vec<String>| match after {
            Some(after) => after.iter().find(|t| named(t, by)).map(|t| columns.into_iter().filter(|c| t.columns.iter().any(|o| folded(&o.name, d) == *c)).collect()),
            None => (!c.temporary.contains(by)).then_some(columns),
        };
        c.holds.iter().filter_map(|(by, rows)| rows.clone().and_then(|(of, columns)| Some((of, held(by, columns?)?)))).collect()
    });
    let mut lost: Vec<Drop> = Vec::new();
    for (i, column) in dropped {
        let t = &before[i];
        let copies: Vec<&Vec<String>> = copies.iter().filter(|(of, _)| column.is_none() && named(t, of)).map(|(_, columns)| columns).collect();
        if copies.is_empty() {
            lost.push((i, column));
        } else {
            lost.extend(t.columns.iter().filter(|c| c.stored && !copies.iter().any(|has| has.contains(&folded(&c.name, d)))).map(|c| (i, Some(c.name.clone()))));
        }
    }
    let stated: Vec<Vec<String>> = texts.iter().flat_map(|sql| crate::sql::stated(sql, LOSES, d)).map(|line| name_parts(line, d).iter().map(|p| folded(p, d)).collect()).collect();
    // A name with no schema is the table it means here, or the only one of that name.
    let says = |parts: &[String], t: &Table| match parts {
        [name] => *name == folded(&t.name, d) && (t.bare || before.iter().filter(|o| folded(&o.name, d) == *name).count() == 1),
        [_, _] => parts.join(".") == whole(t),
        _ => false,
    };
    let mut out: Vec<String> = Vec::new();
    for (i, column) in lost {
        let t = &before[i];
        let said = stated.iter().any(|parts| {
            says(parts, t) || matches!((&column, parts.split_last()), (Some(c), Some((last, table))) if *last == folded(c, d) && says(table, t))
        });
        let name = [(!t.bare).then_some(&t.schema), Some(&t.name), column.as_ref()].into_iter().flatten().map(|p| quoted(p, d)).collect::<Vec<_>>().join(".");
        let what = format!("{} {name}", if column.is_some() { "column" } else { "table" });
        if !said && !out.contains(&what) {
            out.push(what);
        }
    }
    out
}

/// What names, in a comment of a migration's file, a table or a column it drops, as `migrate new`
/// heads a file with.
const LOSES: &str = "loses data";

/// Those lines for what [`unstated`] gives.
pub(crate) fn lines(lost: &[String]) -> Vec<String> {
    lost.iter().map(|l| crate::sql::stating(LOSES, l.split_once(' ').map_or(l.as_str(), |(_, name)| name))).collect()
}

/// A name as a statement writes it: quoted where it must be.
fn quoted(name: &str, d: Dialect) -> String {
    let plain = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !(d == Dialect::Postgres && name.chars().any(|c| c.is_ascii_uppercase()));
    match d {
        _ if plain => name.to_string(),
        Dialect::Mysql => format!("`{}`", name.replace('`', "``")),
        Dialect::Sqlserver => format!("[{}]", name.replace(']', "]]")),
        Dialect::Postgres | Dialect::Sqlite => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(name: &str, columns: &[&str]) -> Table {
        let (schema, name, bare) = name.split_once('.').map_or(("public", name, true), |(s, n)| (s, n, false));
        Table { id: format!("{schema}.{name}"), schema: schema.into(), name: name.into(), bare, parents: vec![], columns: columns.iter().map(|c| Column { id: c.to_string(), name: c.to_string(), stored: true, inherited: false }).collect() }
    }

    fn held() -> [Table; 2] {
        [table("posts", &["id", "title", "key"]), table("users", &["id", "email", "nick"])]
    }

    /// What a database asked only before the statements run says of them.
    fn reads(d: Dialect, sql: &str) -> Vec<String> {
        unstated(sql, d, &held(), None, &[sql.to_string()])
    }

    /// What one asked after says, where it then holds `after` beside its posts.
    fn leaves(d: Dialect, sql: &str, after: Vec<Table>) -> Vec<String> {
        let after: Vec<Table> = std::iter::once(table("posts", &["id", "title", "key"])).chain(after).collect();
        unstated(sql, d, &held(), Some(&after), &[sql.to_string()])
    }

    #[test]
    fn a_drop_is_read_through_renames_and_past_what_the_file_makes() {
        for d in [Dialect::Mysql, Dialect::Sqlite] {
            assert_eq!(reads(d, "alter table users drop column nick;"), ["column users.nick"]);
            assert_eq!(reads(d, "drop table if exists users; drop table posts;"), ["table users", "table posts"]);
            assert_eq!(reads(d, "alter table users rename to people; drop table people;"), ["table users"]);
            assert_eq!(reads(d, "alter table users rename column nick to handle; alter table users drop column handle;"), ["column users.nick"]);
            assert_eq!(reads(d, "create table scratch (id integer); drop table scratch;"), [""; 0]);
            assert_eq!(reads(d, "drop index users_email;"), [""; 0]);
        }
    }

    #[test]
    fn mysqls_own_forms_are_read() {
        let d = Dialect::Mysql;
        assert_eq!(reads(d, "drop tables users, posts;"), ["table users", "table posts"]);
        // Each action names what the table held before the statement, wherever its rename stands.
        assert_eq!(reads(d, "alter table users rename to people, drop column nick;"), ["column users.nick"]);
        assert_eq!(reads(d, "alter table users rename column email to nick, drop column nick;"), ["column users.nick"]);
        assert_eq!(reads(d, "alter table posts drop key title;"), [""; 0]);
    }

    #[test]
    fn sql_servers_statements_need_no_semicolon() {
        let d = Dialect::Sqlserver;
        assert_eq!(reads(d, "drop fulltext index on users\ndrop table users"), ["table users"]);
        assert_eq!(reads(d, "alter fulltext index on users drop (email)\nalter table users drop column email, nick\ncommit"), ["column users.email", "column users.nick"]);
        assert_eq!(reads(d, "alter table users drop constraint nick"), [""; 0]);
    }

    #[test]
    fn a_file_says_what_it_loses() {
        let d = Dialect::Sqlite;
        assert_eq!(reads(d, "-- loses data: users.nick\nalter table users drop column nick;"), [""; 0]);
        assert_eq!(reads(d, "-- loses data: Users\ndrop table users;"), [""; 0]);
        assert_eq!(reads(d, "-- loses data: posts\ndrop table users;"), ["table users"]);
        assert_eq!(reads(d, "-- loses data: users.email\ndrop table users;"), ["table users"]);
        // A type change's line gives its reason after the name, and drops nothing.
        assert_eq!(reads(d, "-- loses data: users.nick changes from text to integer\nalter table users drop column nick;"), ["column users.nick"]);
    }

    #[test]
    fn what_the_statements_leave_unsaid_is_read_off_sqlites_catalog() {
        let d = Dialect::Sqlite;
        let users = || table("users", &["id", "email"]);
        assert_eq!(leaves(d, "alter table users drop column 'nick';", vec![users()]), ["column users.nick"]);
        // However it is said: here, not at all.
        assert_eq!(leaves(d, "", vec![users()]), ["column users.nick"]);
        assert_eq!(leaves(d, "", vec![]), ["table users"]);
        assert_eq!(leaves(d, "alter table users rename to people;", vec![table("people", &["id", "email", "nick"])]), [""; 0]);
        assert_eq!(leaves(d, "alter table users rename column nick to handle;", vec![table("users", &["id", "email", "handle"])]), [""; 0]);
        // The catalog alone shows a table dropped and made again as one left alone.
        assert_eq!(leaves(d, "drop table users; create table users (id integer, email text, nick text);", vec![table("users", &["id", "email", "nick"])]), ["table users"]);
    }

    #[test]
    fn a_table_copied_whole_is_dropped_but_for_what_the_copy_leaves_out() {
        let d = Dialect::Sqlite;
        let rebuilt = |columns: &str| format!("create table _users (id integer, email text, nick text); insert into _users ({columns}) select {columns} from users; drop table users; alter table _users rename to users;");
        let users = || vec![table("users", &["id", "email", "nick"])];
        assert_eq!(leaves(d, &rebuilt("id, email, nick"), users()), [""; 0]);
        assert_eq!(leaves(d, &rebuilt("id, email"), users()), ["column users.nick"]);
        // The copy loses a column of its own once it has the name.
        assert_eq!(leaves(d, &format!("{}alter table users drop column nick;", rebuilt("id, email, nick")), vec![table("users", &["id", "email"])]), ["column users.nick"]);
        assert_eq!(leaves(d, "alter table users rename to old; create table users (id integer, email text, nick text); insert into users (id, email, nick) select id, email, nick from old; drop table old;", users()), [""; 0]);
        // A copy the database doesn't end with keeps nothing: a temporary one, or one dropped too.
        for kept in ["create temp table kept as", "create table temp.kept as", "create table kept as"] {
            assert_eq!(leaves(d, &format!("{kept} select id, email, nick from users; drop table users;"), vec![]), ["table users"]);
        }
        assert_eq!(leaves(d, "create table kept as select id, email, nick from users; drop table users;", vec![table("kept", &["id", "email", "nick"])]), [""; 0]);
    }

    #[test]
    fn a_name_with_no_schema_is_the_one_it_means() {
        let before = [table("audit.users", &["id"]), table("users", &["id"]), table("audit.log", &["id"])];
        let lost = |sql: &str, after: &[Table]| unstated(sql, Dialect::Postgres, &before, Some(after), &[sql.to_string()]);
        assert_eq!(lost("-- loses data: users", &[table("audit.log", &["id"])]), ["table audit.users"]);
        assert_eq!(lost("-- loses data: log", &[table("audit.users", &["id"]), table("users", &["id"])]), [""; 0]);
        assert_eq!(lines(&lost("", &[])), ["-- loses data: audit.users", "-- loses data: users", "-- loses data: audit.log"]);
        // A copy of one is none of the other's.
        assert_eq!(lost("create table kept as select id from users; drop table audit.users;", &[table("users", &["id"]), table("audit.log", &["id"]), table("kept", &["id"])]), ["table audit.users"]);
    }

    #[test]
    fn a_partition_goes_with_its_table_until_it_is_detached() {
        let part = |columns: &[&str]| {
            let mut t = Table { parents: vec!["public.events".into()], ..table("events_2026", columns) };
            t.columns.iter_mut().for_each(|c| c.inherited = true);
            t
        };
        let before = [table("events", &["id", "payload"]), part(&["id", "payload"])];
        let lost = |after: &[Table]| unstated("", Dialect::Postgres, &before, Some(after), &[]);
        assert_eq!(lost(&[]), ["table events"]);
        assert_eq!(lost(&[table("events", &["id", "payload"])]), ["table events_2026"]);
        assert_eq!(lost(&[table("events", &["id"]), part(&["id"])]), ["column events.payload"]);
        assert_eq!(lost(&[table("events", &["id", "payload"]), table("events_2026", &["id"])]), ["column events_2026.payload"]);
    }

    #[test]
    fn a_name_is_quoted_where_a_statement_needs_it() {
        let before = [table("Users", &["full name"])];
        let after = [table("Users", &[])];
        let lost = unstated("", Dialect::Postgres, &before, Some(&after), &[]);
        assert_eq!(lost, [r#"column "Users"."full name""#]);
        assert_eq!(unstated("", Dialect::Postgres, &before, Some(&after), &lines(&lost)), [""; 0]);
    }
}
