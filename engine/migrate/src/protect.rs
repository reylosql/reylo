//! A database marked protected: one that holds a table named `__protected`. The development commands
//! refuse it, and a deploy refuses a migration that drops a table or a column its file doesn't say it
//! loses. The mark is the table's being there, in any schema, so that any tool can read it and nothing
//! has to parse it; a row's `note` is for the person who meets the refusal.

use crate::commands::{folded, name_changes, name_parts, unquoted};
use crate::db::Db;
use crate::{Dialect, Error};
use reylo_engine_core::history::PROTECTED_TABLE;
use std::collections::{BTreeMap, BTreeSet};

/// The mark on a protected database.
pub(crate) struct Mark {
    /// The first note it holds.
    pub note: Option<String>,
}

/// The mark `db` holds, or None where it isn't protected.
pub(crate) async fn mark(db: &mut Db) -> Result<Option<Mark>, Error> {
    let tables = marks(db).await?;
    if tables.is_empty() {
        return Ok(None);
    }
    Ok(Some(Mark { note: notes(db, &tables).await?.into_iter().next() }))
}

/// Takes the mark off `db`, every table of its name, since any one of them protects: the notes that
/// went with it, or None where there was no mark.
#[cfg(feature = "cli")]
pub(crate) async fn lift(db: &mut Db) -> Result<Option<Vec<String>>, Error> {
    let tables = marks(db).await?;
    if tables.is_empty() {
        return Ok(None);
    }
    let notes = notes(db, &tables).await?;
    db.exec(&format!("drop table {}", tables.join(", "))).await?;
    Ok(Some(notes))
}

/// The tables that mark `db`, each as a statement names it.
async fn marks(db: &mut Db) -> Result<Vec<String>, Error> {
    let sql = match db.dialect() {
        // In whatever schema, one the project's `migrate.exclude` names among them: it marks the database.
        Dialect::Postgres => format!("select format('%I.%I', n.nspname, c.relname) as t from pg_class c join pg_namespace n on n.oid = c.relnamespace where c.relname = '{PROTECTED_TABLE}' and c.relkind in ('r', 'p') and n.nspname not like 'pg\\_temp%' order by c.oid"),
        Dialect::Mysql => format!("select table_name as t from information_schema.tables where table_schema = database() and table_name = '{PROTECTED_TABLE}' and table_type = 'BASE TABLE'"),
        Dialect::Sqlite => format!("select name as t from sqlite_schema where type = 'table' and lower(name) = '{PROTECTED_TABLE}'"),
        Dialect::Sqlserver => format!("select quotename(schema_name(schema_id)) + '.' + quotename(name) as t from sys.tables where name = '{PROTECTED_TABLE}' order by object_id"),
    };
    Ok(db.rows(&sql).await?.iter().map(|r| r.text("t").to_string()).collect())
}

/// The notes `tables` hold, each on one line.
async fn notes(db: &mut Db, tables: &[String]) -> Result<Vec<String>, Error> {
    let mut out = vec![];
    for table in tables {
        // A table made by hand may have no such column, and a role may not read it: neither unmarks it.
        let rows = match db.rows(&format!("select note as note from {table}")).await {
            Err(e) if e.is_unreachable() => return Err(e),
            rows => rows.unwrap_or_default(),
        };
        out.extend(rows.iter().map(|r| r.text("note").split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty()));
    }
    Ok(out)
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
#[derive(Clone)]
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
    /// Whether its rows are its own, not another table's: a full-text index of a table's text
    /// (`content='notes'`) holds none. One whose aren't loses nothing by its drop.
    own: bool,
    columns: Vec<Column>,
}

#[derive(Clone)]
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

/// The tables `db` holds, but those a migration tool or an extension keeps: what the project's own
/// `migrate.exclude` names holds rows as any other does. The mark is among them, so a migration that
/// takes it off says so.
pub(crate) async fn stored(db: &mut Db) -> Result<Vec<Table>, Error> {
    crate::exclude::scope(Default::default(), tables(db, "true")).await
}

/// The tables `db` holds once a migration has run in its transaction, which has yet to commit. On
/// Postgres a drop holds its table locked until then, so a table the transaction doesn't hold so is as
/// it was in `before`, whatever another session did to it meanwhile; and those it does are few to read
/// while they are locked.
pub(crate) async fn left(db: &mut Db, before: &[Table]) -> Result<Vec<Table>, Error> {
    if db.dialect() != Dialect::Postgres {
        return stored(db).await;
    }
    const HELD: &str = "select l.relation from pg_locks l where l.pid = pg_backend_pid() and l.locktype = 'relation' and l.mode = 'AccessExclusiveLock' and l.granted";
    let held: BTreeSet<String> = db.rows(&format!("select h.relation::text as id from ({HELD}) h")).await?.iter().map(|r| r.text("id").to_string()).collect();
    let mut out = tables(db, &format!("c.oid in ({HELD})")).await?;
    out.extend(before.iter().filter(|t| !held.contains(&t.id)).cloned());
    Ok(out)
}

/// `theirs`, a database's tables, as those of them `shadow` lacks: the rest are there for what a name
/// means, and lose nothing. A MySQL table's schema is its database, which a shadow's is not.
#[cfg(feature = "cli")]
pub(crate) fn beyond(d: Dialect, theirs: Vec<Table>, shadow: &[Table]) -> Vec<Table> {
    let there = |t: &Table| shadow.iter().any(|s| s.name == t.name && (d == Dialect::Mysql || s.schema == t.schema));
    theirs.into_iter().map(|t| Table { own: t.own && !there(&t), ..t }).collect()
}

/// The tables [`stored`] gives, on Postgres those that meet the condition `only` on their `pg_class` row `c`.
async fn tables(db: &mut Db, only: &str) -> Result<Vec<Table>, Error> {
    let marked = |column: &str| format!("({} or lower({column}) = '{PROTECTED_TABLE}')", crate::catalog::not_history(column));
    let rows = match db.dialect() {
        Dialect::Postgres => {
            // Aurora DSQL has no table that inherits from another, and isn't asked what this reads elsewhere.
            let (bare, parents) = match db.is_dsql() {
                true => ("n.nspname = current_schema()", "null"),
                false => ("pg_table_is_visible(c.oid)", "(select string_agg(i.inhparent::text, ',') from pg_inherits i where i.inhrelid = c.oid)"),
            };
            db.rows(&format!(
                "select c.oid::text as id, n.nspname as s, c.relname as t, ({bare})::text as bare, {parents} as parents,
                   a.attnum::text as cid, a.attname as c, (a.attgenerated = '')::text as own, (a.attinhcount > 0)::text as inherited
                 from pg_class c join pg_namespace n on n.oid = c.relnamespace left join pg_attribute a on a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped
                 where {only} and c.relkind in ('r', 'p') and n.nspname not in ('pg_catalog', 'information_schema') and n.nspname not like 'pg\\_temp%' and {} and {} order by n.nspname, c.relname, c.oid, a.attnum",
                marked("c.relname"),
                crate::catalog::not_extension("pg_class", "c")
            ))
            .await?
        }
        Dialect::Mysql => {
            db.rows(&format!(
                "select t.table_name as id, t.table_schema as s, t.table_name as t, 'true' as bare, null as parents, c.column_name as cid, c.column_name as c, case when coalesce(c.generation_expression, '') = '' then 'true' else 'false' end as own, 'false' as inherited
                 from information_schema.tables t join information_schema.columns c on c.table_schema = t.table_schema and c.table_name = t.table_name
                 where t.table_schema = database() and t.table_type = 'BASE TABLE' and {} order by t.table_name, c.ordinal_position",
                marked("t.table_name")
            ))
            .await?
        }
        Dialect::Sqlserver => {
            db.rows(&format!(
                "select cast(t.object_id as varchar(20)) as id, s.name as s, t.name as t, case when s.name = schema_name() then 'true' else 'false' end as bare, cast(m.object_id as varchar(20)) as parents,
                   cast(c.column_id as varchar(20)) as cid, c.name as c, case when c.is_computed = 1 then 'false' else 'true' end as own, case when m.object_id is null then 'false' else 'true' end as inherited
                 from sys.tables t join sys.schemas s on s.schema_id = t.schema_id join sys.columns c on c.object_id = t.object_id left join sys.tables m on m.history_table_id = t.object_id
                 where t.is_ms_shipped = 0 and {} order by s.name, t.name, c.column_id",
                marked("t.name")
            ))
            .await?
        }
        // One statement, since a libSQL server answers each over the network. A virtual table's columns
        // are its module's to say, which this connection may not have. Turso's engine takes no schema
        // beside the pragma's table, which elsewhere keeps a temporary table of the name out of it.
        Dialect::Sqlite => {
            db.rows(&format!(
                "select l.name as id, 'main' as s, l.name as t, 'true' as bare, null as parents, x.name as cid, x.name as c, case when x.hidden = 0 then 'true' else 'false' end as own, 'false' as inherited,
                   l.type as kind, case when l.type = 'virtual' then (select v.sql from sqlite_schema v where v.type = 'table' and v.name = l.name) end as module
                 from (select name, type from pragma_table_list where schema = 'main' and type in ('table', 'virtual', 'shadow') and ({} or lower(name) = '{PROTECTED_TABLE}')) l
                   left join pragma_table_xinfo(case when l.type <> 'virtual' then l.name end{}) x on true
                 order by l.name, x.cid",
                crate::catalog::sqlite_project("name"),
                if db.is_turso() { "" } else { ", 'main'" }
            ))
            .await?
        }
    };
    let mut out: Vec<Table> = Vec::new();
    // SQLite takes any table named as a virtual one's own (`docs_content`) for one. Those it keeps go
    // with it; one a full-text table reads its text from, or named as one it doesn't keep, is the project's.
    let contents: Vec<(String, String)> = rows.iter().filter_map(|r| Some((r.text("t").to_lowercase(), content(r.get("module")?)?))).collect();
    let project = |r: &crate::db::Row| r.text("kind") != "shadow" || contents.iter().any(|(index, text)| *text == r.text("t").to_lowercase() || format!("{index}_content") == r.text("t").to_lowercase());
    for r in rows.iter().filter(|r| r.get("kind").is_none() || project(r)) {
        if out.last().is_none_or(|t| t.id != r.text("id")) {
            let parents = r.get("parents").map(|p| p.split(',').map(String::from).collect()).unwrap_or_default();
            out.push(Table { id: r.text("id").into(), schema: r.text("s").into(), name: r.text("t").into(), bare: r.flag("bare"), parents, own: r.get("module").and_then(content).is_none_or(|text| text.is_empty()), columns: vec![] });
        }
        if let (Some(table), Some(id)) = (out.last_mut(), r.get("cid")) {
            table.columns.push(Column { id: id.into(), name: r.text("c").into(), stored: r.flag("own"), inherited: r.flag("inherited") });
        }
    }
    Ok(out)
}

/// The table a full-text table's text says holds its rows (`content='notes'`), in lowercase: empty for
/// one that keeps an index alone (`content=''`), and None for one that keeps its own.
fn content(sql: &str) -> Option<String> {
    let tokens = crate::sql::tokenize(sql, Dialect::Sqlite);
    tokens.windows(3).find(|w| w[0].upper() == "CONTENT" && w[1].text == "=").map(|w| unquoted(&w[2].text, Dialect::Sqlite).to_lowercase())
}

/// A table dropped, or a column of one.
struct Drop {
    /// Which of the tables the database held.
    of: usize,
    column: Option<String>,
    /// The table's schema and name as it was dropped, which the migration may have changed first, and
    /// whether the name alone means it.
    then: (String, String, bool),
}

/// What the catalog no longer has of `before`, by its ids.
fn gone(before: &[Table], after: &[Table]) -> Vec<Drop> {
    let after: BTreeMap<&str, &Table> = after.iter().map(|t| (t.id.as_str(), t)).collect();
    let missing = |t: &Table, c: &Column| after.get(t.id.as_str()).is_some_and(|now| !now.columns.iter().any(|o| o.id == c.id));
    let parents = |t: &Table| before.iter().filter(|p| t.parents.contains(&p.id)).collect::<Vec<_>>();
    let mut out = Vec::new();
    for (of, t) in before.iter().enumerate() {
        let Some(now) = after.get(t.id.as_str()) else {
            // One that goes with its parent is the parent's drop.
            if !parents(t).iter().any(|p| !after.contains_key(p.id.as_str())) {
                out.push(Drop { of, column: None, then: (t.schema.clone(), t.name.clone(), t.bare) });
            }
            continue;
        };
        for c in t.columns.iter().filter(|c| c.stored && missing(t, c)) {
            // So is a column its parent lost; but one of a table detached first is its own.
            if !(c.inherited && parents(t).iter().any(|p| !after.contains_key(p.id.as_str()) || p.columns.iter().any(|o| o.name == c.name && missing(p, o)))) {
                out.push(Drop { of, column: Some(c.name.clone()), then: (now.schema.clone(), now.name.clone(), now.bare) });
            }
        }
    }
    out
}

/// A table that holds the rows of one the database held, as the statements so far leave it.
struct Holder {
    name: String,
    of: usize,
    /// Its columns that hold one of that table's, each by its name here with that one's.
    columns: Vec<(String, String)>,
    /// Whether a statement copied the rows here, rather than the table being the one that was there.
    copy: bool,
}

/// What the statements of `sql` drop of `before`, each name followed through the renames ahead of it:
/// a table the migration made itself is none of the database's. Where `after` is what the catalog holds
/// once they ran, what they don't account for there is dropped too, however they say it.
///
/// SQLite changes a table by copying its rows into a new one that takes its name, so there a table
/// dropped is still there where one its rows were copied into ([`Copy`]) ends under its name, but for
/// the columns the copy leaves out. Which rows it copies, and what it makes of a column's values, is a
/// change to rows.
fn read(sql: &str, d: Dialect, before: &[Table], after: Option<&[Table]>) -> Vec<Drop> {
    use crate::sql::TokenKind;
    let mut now: Vec<Holder> = before
        .iter()
        .enumerate()
        .map(|(of, t)| Holder { name: folded(&t.name, d), of, columns: t.columns.iter().filter(|c| c.stored).map(|c| (folded(&c.name, d), c.name.clone())).collect(), copy: false })
        .collect();
    let (mut out, mut dropped) = (Vec::new(), Vec::new());
    let drop_of = |h: &Holder, column: Option<String>| Drop { of: h.of, column, then: (before[h.of].schema.clone(), h.name.clone(), before[h.of].bare) };
    // The columns the table of that name ends with, which an insert that names none fills in order.
    let end = |of: usize| after.and_then(|after| after.iter().find(|t| folded(&t.name, d) == folded(&before[of].name, d))).map(|t| t.columns.iter().filter(|c| c.stored).map(|c| folded(&c.name, d)).collect::<Vec<_>>()).unwrap_or_default();
    for s in crate::sql::split_statements(&apart(sql, d), d) {
        if let Some(copy) = (d == Dialect::Sqlite).then(|| Copy::of(&s)).flatten() {
            let made: Vec<Holder> = now.iter().filter(|h| h.name == copy.from).map(|h| Holder { name: copy.into.clone(), of: h.of, columns: copy.holds(&h.columns, end(h.of)), copy: true }).collect();
            for made in made {
                match now.iter_mut().find(|h| h.copy && h.name == made.name && h.of == made.of) {
                    Some(h) => h.columns.extend(made.columns),
                    None => now.push(made),
                }
            }
        }
        // Aurora DSQL, whose catalog isn't asked after.
        if d == Dialect::Postgres && s.tokens.len() > 2 && s.tokens[0].upper() == "DROP" && s.tokens[1].upper() == "SCHEMA" {
            let schemas: Vec<String> = s.tokens[2..].iter().filter(|t| matches!(t.kind, TokenKind::Word | TokenKind::Quoted)).map(|t| unquoted(&t.text, d)).collect();
            let (gone, rest): (Vec<Holder>, Vec<Holder>) = now.into_iter().partition(|h| schemas.contains(&before[h.of].schema));
            dropped.extend(gone);
            now = rest;
        }
        for change in name_changes(&s.text, d) {
            let (schema, name) = (change.table.0.map(|s| folded(&s, d)), folded(&change.table.1, d));
            let is = |h: &Holder| h.name == name && schema.as_ref().is_none_or(|s| *s == folded(&before[h.of].schema, d));
            // A name with no schema is the table it means here, where there is one.
            let bare = schema.is_none() && now.iter().any(|h| is(h) && before[h.of].bare);
            let (hit, rest): (Vec<Holder>, Vec<Holder>) = now.into_iter().partition(|h| is(h) && (!bare || before[h.of].bare));
            now = rest;
            for mut h in hit {
                match (change.column.as_ref().map(|c| folded(c, d)), &change.new) {
                    (None, Some(new)) => h.name = folded(new, d),
                    (None, None) => {
                        if !h.copy {
                            dropped.push(h);
                        }
                        continue;
                    }
                    (Some(column), Some(new)) => h.columns.iter_mut().filter(|(here, _)| *here == column).for_each(|(here, _)| *here = folded(new, d)),
                    (Some(column), None) => {
                        let (lost, left): (Vec<_>, Vec<_>) = std::mem::take(&mut h.columns).into_iter().partition(|(here, _)| *here == column);
                        h.columns = left;
                        if !h.copy {
                            out.extend(lost.into_iter().map(|(_, had)| drop_of(&h, Some(had))));
                        }
                    }
                }
                now.push(h);
            }
        }
    }
    // Each table the catalog doesn't show as the statements leave it.
    let there = |name: &str| after.map(|after| after.iter().find(|t| folded(&t.name, d) == name));
    for h in &dropped {
        let own = folded(&before[h.of].name, d);
        let kept = now.iter().find(|k| k.copy && k.of == h.of && (k.name == h.name || k.name == own) && there(&k.name).is_none_or(|t| t.is_some()));
        let Some(kept) = kept else {
            out.push(drop_of(h, None));
            continue;
        };
        let end = there(&kept.name).flatten();
        let holds = |had: &str| kept.columns.iter().any(|(here, c)| c == had && end.is_none_or(|t| t.columns.iter().any(|o| folded(&o.name, d) == *here)));
        // One made a generated column under its name has its values given again.
        let computed = |here: &str| end.is_some_and(|t| t.columns.iter().any(|o| !o.stored && folded(&o.name, d) == here));
        out.extend(h.columns.iter().filter(|(here, had)| !holds(had) && !computed(here)).map(|(_, had)| drop_of(h, Some(had.clone()))));
    }
    for h in now.iter().filter(|h| !h.copy) {
        match there(&h.name) {
            None => {}
            Some(None) => out.push(drop_of(h, None)),
            Some(Some(t)) => out.extend(h.columns.iter().filter(|(here, _)| !t.columns.iter().any(|o| folded(&o.name, d) == *here)).map(|(_, had)| drop_of(h, Some(had.clone())))),
        }
    }
    out.retain(|x| before[x.of].own);
    out
}

/// A SQLite statement that copies a table's rows into another: `insert into x (a, b) select a, b from t`,
/// or `create table x as select a, b as c from t`. The table is the one its `from` opens with, itself or
/// through a query there or in a `with`, each of whose rows it may read, whatever it joins to them.
struct Copy {
    into: String,
    from: String,
    terms: Vec<Term>,
    /// The columns it says it writes.
    list: Vec<String>,
    /// Whether it makes the table it writes, whose columns take the terms' names.
    makes: bool,
}

/// One term of a copy's `select`.
enum Term {
    /// Every column of the table's.
    Every,
    /// Another: the table's column it is, where it is one alone, and the name it is given.
    One(Option<String>, Option<String>),
}

impl Copy {
    fn of(s: &crate::sql::Statement) -> Option<Copy> {
        use crate::sql::TokenKind;
        let d = Dialect::Sqlite;
        let t = &s.tokens;
        let up: Vec<String> = t.iter().map(|x| x.upper()).collect();
        let word = |k: usize| up.get(k).map(String::as_str).unwrap_or_default();
        let name = |k: usize| t.get(k).filter(|x| matches!(x.kind, TokenKind::Word | TokenKind::Quoted)).map(|x| folded(&unquoted(&x.text, d), d));
        // A table's name may be a string, as anywhere SQLite takes one.
        let any = |k: usize| t.get(k).map(|x| folded(&unquoted(&x.text, d), d));
        let symbol = |k: usize, c: &str| t.get(k).is_some_and(|x| x.kind == TokenKind::Symbol && x.text == c);
        let mut depth = 0i32;
        let depths: Vec<i32> = (0..t.len())
            .map(|k| {
                depth -= i32::from(symbol(k, ")"));
                let at = depth;
                depth += i32::from(symbol(k, "("));
                at
            })
            .collect();
        let find = |from: usize, w: &str, deep: i32| (from..t.len()).take_while(|&k| depths[k] >= deep).find(|&k| depths[k] == deep && up[k] == w && !(w == "FROM" && word(k.wrapping_sub(1)) == "DISTINCT"));
        // A dotted name's last part, from token `k`.
        let last = |mut k: usize| {
            while symbol(k + 1, ".") {
                k += 2;
            }
            k
        };
        let makes = word(0) == "CREATE";
        let into = match word(0) {
            "INSERT" | "REPLACE" | "WITH" => last(find(0, "INTO", 0)? + 1),
            "CREATE" => last((find(1, "TABLE", 0)? + 1..t.len()).find(|&k| !matches!(word(k), "IF" | "NOT" | "EXISTS"))?),
            _ => return None,
        };
        let select = find(into, "SELECT", 0)?;
        let list: Vec<String> = if !makes && symbol(into + 1, "(") { (into + 2..select).take_while(|&k| !symbol(k, ")")).filter_map(name).collect() } else { vec![] };
        let open = find(select, "FROM", 0)?;
        // The table a `from` opens with, through a query in its place or one a `with` names.
        let mut at = open + 1;
        let mut from = None;
        for _ in 0..t.len() {
            let inner = if symbol(at, "(") {
                Some(at)
            } else {
                let named = any(last(at))?;
                // A name with its schema is a table's, never a query's.
                match (1..select).find(|&k| last(at) == at && depths[k] == 0 && (matches!(word(k - 1), "WITH" | "RECURSIVE") || symbol(k - 1, ",")) && any(k).as_deref() == Some(named.as_str())) {
                    // One that names its own columns may give another's under the table's.
                    Some(k) => Some((k + 1..select).find(|&k| !matches!(word(k), "AS" | "NOT" | "MATERIALIZED")).filter(|&j| j > k + 1 && j < at)?),
                    None => {
                        from = Some(named);
                        None
                    }
                }
            };
            let Some(paren) = inner else { break };
            at = find(paren + 1, "FROM", depths[paren] + 1)? + 1;
        }
        const AFTER: &[&str] = &["WHERE", "ORDER", "GROUP", "LIMIT", "LEFT", "RIGHT", "FULL", "INNER", "OUTER", "CROSS", "NATURAL", "JOIN", "ON", "UNION", "EXCEPT", "INTERSECT", "HAVING", "WINDOW", "RETURNING", "INDEXED", "NOT"];
        // What the terms call it: its alias, else its name.
        let source = if symbol(open + 1, "(") { (open + 2..t.len()).find(|&k| depths[k] == 0)? } else { last(open + 1) };
        let alias = if word(source + 1) == "AS" { name(source + 2) } else { name(source + 1).filter(|_| !AFTER.contains(&word(source + 1))) };
        let called = alias.or_else(|| any(source));
        let start = select + 1 + usize::from(matches!(word(select + 1), "DISTINCT" | "ALL"));
        let mut terms = Vec::new();
        for term in (start..open).collect::<Vec<_>>().split(|&k| depths[k] == 0 && symbol(k, ",")) {
            let &[first, ..] = term else { continue };
            // Its own, or another's: without a table before it, SQLite refuses a name two tables hold.
            let end = last(first);
            let ours = end == first || name(end - 2) == called;
            let rest = first + term.len() - end - 1;
            let given = match rest {
                0 => None,
                1 => name(end + 1),
                2 if word(end + 1) == "AS" => name(end + 2),
                _ => term.iter().rev().find(|&&k| depths[k] == 0 && word(k) == "AS").and_then(|&k| name(k + 1)),
            };
            let alone = rest == 0 || (rest == 1 && given.is_some()) || (rest == 2 && word(end + 1) == "AS");
            terms.push(match alone && ours {
                true if symbol(end, "*") => Term::Every,
                true => Term::One(name(end), given.or_else(|| name(end))),
                false => Term::One(None, given.or_else(|| name(end).filter(|_| rest == 0))),
            });
        }
        Some(Copy { into: any(into)?, from: from?, terms, list, makes })
    }

    /// The columns written that keep one of `columns`, the table's as [`Holder::columns`] gives them:
    /// one under its name, whatever is written there, and one that is that column alone, under any.
    /// `end` is what the table written ends with, in order.
    fn holds(&self, columns: &[(String, String)], end: Vec<String>) -> Vec<(String, String)> {
        let mut each: Vec<(Option<&str>, Option<&str>)> = Vec::new();
        for term in &self.terms {
            match term {
                Term::Every => each.extend(columns.iter().map(|(here, _)| (Some(here.as_str()), Some(here.as_str())))),
                Term::One(column, given) => each.push((column.as_deref(), given.as_deref())),
            }
        }
        let list = if self.list.is_empty() && !self.makes { &end } else { &self.list };
        let mut out = Vec::new();
        for (i, (column, given)) in each.iter().enumerate() {
            let Some(to) = (if list.len() == each.len() { Some(list[i].as_str()) } else { *given }) else { continue };
            out.extend(columns.iter().filter(|(here, _)| here == to || Some(here.as_str()) == *column).map(|(_, had)| (to.to_string(), had.clone())));
        }
        out
    }
}

/// `sql`'s `drop table` and `alter table` statements on SQL Server, whose statements need no semicolon
/// between them, and may stand in a block: each from its first word to the next statement's, or the end.
/// What a procedure's body says is said when it is called, not here. Every other database's statements
/// as they are.
fn apart(sql: &str, d: Dialect) -> String {
    if d != Dialect::Sqlserver {
        return sql.to_string();
    }
    const OPENS: &[&str] = &["DROP", "ALTER", "CREATE", "INSERT", "UPDATE", "DELETE", "MERGE", "TRUNCATE", "SELECT", "DECLARE", "EXEC", "EXECUTE", "IF", "BEGIN", "END", "COMMIT", "ROLLBACK", "PRINT", "THROW", "GO"];
    let mut out = String::new();
    for s in crate::sql::split_statements(sql, d).iter().filter(|s| !crate::sql::whole_batch(&s.tokens)) {
        let t = &s.tokens;
        let word = |k: usize| t.get(k).map(crate::sql::Token::upper).unwrap_or_default();
        for k in (0..t.len()).filter(|&k| matches!(word(k).as_str(), "DROP" | "ALTER") && word(k + 1) == "TABLE") {
            // An action of the same `alter table`, and `if exists`, open with a word that opens a statement too.
            let within = |j: usize| match word(j).as_str() {
                "DROP" | "ALTER" => word(k) == "ALTER" && matches!(word(j + 1).as_str(), "COLUMN" | "CONSTRAINT" | "PERIOD" | "IF"),
                "IF" => word(j + 1) == "EXISTS",
                _ => false,
            };
            let end = (k + 2..t.len()).find(|&j| t[j].text == ";" || (OPENS.contains(&word(j).as_str()) && !within(j))).unwrap_or(t.len());
            out.push_str(&sql[t[k].start..t[end - 1].end]);
            out.push_str(";\n");
        }
    }
    out
}

/// What a migration drops that `texts`, its own file and those written with it, don't say it loses,
/// each as `table users` or `column users.nick`: `before` is what the database held, and `after`,
/// where it [is asked](asks_after), what it holds once the migration has run.
pub(crate) fn unstated(sql: &str, d: Dialect, before: &[Table], after: Option<&[Table]>, texts: &[String]) -> Vec<String> {
    let lost = match after {
        Some(after) if keeps_ids(d) => gone(before, after),
        after => read(sql, d, before, after),
    };
    let lines: Vec<&str> = texts.iter().flat_map(|sql| crate::sql::stated(sql, LOSES, d)).collect();
    // A line names it by its parts, or as a plan writes a name, whose dots may be its own.
    let names = |line: &str, parts: &[&str]| {
        let same = |text: &str| folded(line, d) == folded(text, d);
        same(&parts.join(".")) || same(&parts.iter().map(|p| quoted(p, d)).collect::<Vec<_>>().join(".")) || name_parts(line, d).iter().map(|p| folded(p, d)).eq(parts.iter().map(|p| folded(p, d)))
    };
    let mut out: Vec<String> = Vec::new();
    for x in lost {
        let t = &before[x.of];
        // A name with no schema is the table it means here, or the only one of that name.
        let alone = t.bare || before.iter().filter(|o| folded(&o.name, d) == folded(&t.name, d)).count() == 1;
        let (schema, name) = (x.then.0.as_str(), x.then.1.as_str());
        let tables = [alone.then(|| vec![t.name.as_str()]), Some(vec![t.schema.as_str(), t.name.as_str()]), x.then.2.then(|| vec![name]), Some(vec![schema, name])];
        let said = tables.iter().flatten().any(|table| {
            let column = x.column.as_ref().map(|c| table.iter().copied().chain([c.as_str()]).collect::<Vec<_>>());
            lines.iter().any(|line| names(line, table) || column.as_ref().is_some_and(|c| names(line, c)))
                // One made again with none of its columns is said by them all.
                || (x.column.is_none() && !t.columns.is_empty() && t.columns.iter().filter(|c| c.stored).all(|c| lines.iter().any(|line| names(line, &table.iter().copied().chain([c.name.as_str()]).collect::<Vec<_>>()))))
        });
        let name = [(!t.bare).then_some(&t.schema), Some(&t.name), x.column.as_ref()].into_iter().flatten().map(|p| quoted(p, d)).collect::<Vec<_>>().join(".");
        let what = format!("{} {name}", if x.column.is_some() { "column" } else { "table" });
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
        Table { id: format!("{schema}.{name}"), schema: schema.into(), name: name.into(), bare, parents: vec![], own: true, columns: columns.iter().map(|c| Column { id: c.to_string(), name: c.to_string(), stored: true, inherited: false }).collect() }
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
        assert_eq!(reads(d, "drop temporary table users;"), [""; 0]);
        for name in ["temporary", "only"] {
            let sql = format!("alter table {name} drop column id; drop table {name};");
            assert_eq!(unstated(&sql, d, &[table(name, &["id", "note"])], None, &[]), [format!("column {name}.id"), format!("table {name}")]);
        }
    }

    #[test]
    fn sql_servers_statements_need_no_semicolon() {
        let d = Dialect::Sqlserver;
        assert_eq!(reads(d, "drop fulltext index on users\ndrop table users"), ["table users"]);
        assert_eq!(reads(d, "alter fulltext index on users drop (email)\nalter table users drop column email, nick\ncommit"), ["column users.email", "column users.nick"]);
        assert_eq!(reads(d, "alter table users drop constraint nick"), [""; 0]);
        assert_eq!(reads(d, "drop table if exists users\nalter table posts drop column if exists title, column key"), ["column posts.title", "column posts.key", "table users"]);
        assert_eq!(reads(d, "begin try\n  drop table users\n  commit\nend try begin catch rollback; throw; end catch"), ["table users"]);
        assert_eq!(reads(d, "create or alter procedure tidy as begin\n  begin tran; drop table users; commit\nend"), [""; 0]);
        assert_eq!(reads(d, "alter table posts drop column title\nupdate users set email = '', nick = ''\ncommit"), ["column posts.title"]);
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
    fn a_table_sqlite_rebuilds_is_dropped_but_for_the_columns_no_copy_names() {
        let d = Dialect::Sqlite;
        let rebuilt = |copy: &str| format!("create table _users (id integer, email text, nick text); insert into _users {copy} from users; drop table users; alter table _users rename to users;");
        let users = |columns: &[&str]| vec![table("users", columns)];
        let whole = ["id", "email", "nick"];
        for copy in ["(id, email, nick) select id, email, nick", "select *", "select users.*", "select distinct *", "(id, email, nick) select id, lower(email), coalesce(nick, '')", "(id, nick, email) select id, coalesce(nick, email), email"] {
            assert_eq!(leaves(d, &rebuilt(copy), users(&whole)), [""; 0], "{copy}");
        }
        assert_eq!(leaves(d, &rebuilt("(id, email) select id, email"), users(&whole)), ["column users.nick"]);
        assert_eq!(leaves(d, &rebuilt("(id) select count(*)"), users(&whole)), ["column users.email", "column users.nick"]);
        // Under another name, only the column alone is kept: not one an expression reads or is named for,
        // nor another table's.
        for term in ["nick(u.id)", "cast(u.id as nick)", "u.id as nick", "p.nick", "coalesce(u.nick, u.email)", "u.nick is not null", "(select nick from posts)"] {
            let sql = rebuilt(&format!("(id, email, handle) select u.id, u.email, {term}")).replace("from users;", "from users u left join posts p on p.id = u.id;");
            assert_eq!(leaves(d, &sql, users(&["id", "email", "handle"])), ["column users.nick"], "{term}");
        }
        for term in ["nick", "u.nick", "u.nick as n", "nick n"] {
            let sql = rebuilt(&format!("(id, email, handle) select u.id, u.email, {term}")).replace("from users;", "from users as u left join posts p on p.id = u.id;");
            assert_eq!(leaves(d, &sql, users(&["id", "email", "handle"])), [""; 0], "{term}");
        }
        // The rows read through a query, as to keep one of each.
        for copy in ["insert into _users (id, email, nick) select id, email, nick from (select *, row_number() over (partition by email order by id) as n from users) where n = 1", "with u as (select * from users where id > 0) insert into _users select id, email, nick from u", "insert into '_users' select id, lower(email) as e, email is distinct from nick from users"] {
            assert_eq!(leaves(d, &format!("create table _users (id integer, email text, nick text); {copy}; drop table users; alter table _users rename to users;"), users(&whole)), [""; 0], "{copy}");
        }
        // Nor is a table read that the `from` doesn't open with, or a query that takes its name.
        for with in ["users as (select * from posts)", "users(id, email, nick) as (select id, title, key from posts)", "users as materialized (select id, title as email, key as nick from posts)"] {
            let sql = format!("create table _users (id integer, email text, nick text); with {with} insert into _users select id, email, nick from users; drop table users; alter table _users rename to users;");
            assert_eq!(leaves(d, &sql, users(&whole)), ["table users"], "{with}");
        }
        assert_eq!(leaves(d, &rebuilt("select *").replace("from users;", "from 'users';"), users(&whole)), [""; 0]);
        let named = |with: &str, from: &str| format!("create table _users (id integer, email text, nick text); with {with} insert into _users select id, email, nick from {from}; drop table users; alter table _users rename to users;");
        assert_eq!(leaves(d, &named("posts as (select id from users)", "main.posts"), users(&whole)), ["table users"]);
        assert_eq!(leaves(d, &named("users as (select * from main.users)", "users"), users(&whole)), [""; 0]);
        for from in ["select id, title as email, key as nick from posts where id in (select id from users)", "select p.id, u.email, u.nick from posts p join users u on u.id = p.id", "select id, users as email, key as nick from posts"] {
            let sql = format!("create table _users (id integer, email text, nick text); insert into _users (id, email, nick) {from}; drop table users; alter table _users rename to users;");
            assert_eq!(leaves(d, &sql, users(&whole)), ["table users"], "{from}");
        }
        // Around it: a backfill, and a table set aside under another name.
        assert_eq!(leaves(d, &format!("update users set nick = '' where nick is null; {}", rebuilt("(id, email, nick) select id, email, nick")), users(&whole)), [""; 0]);
        assert_eq!(leaves(d, "create table aside as select id, email, nick as oid from users; delete from users; drop table users; create table users (id integer, email text, nick text); insert into users (id, email, nick) select id, email, oid from aside; drop table aside;", users(&whole)), [""; 0]);
        assert_eq!(leaves(d, "alter table users rename to old; create table users (id integer, email text, nick text); insert into users (id, email, nick) select id, email, nick from old; drop table old;", users(&whole)), [""; 0]);
        // A column renamed with it, by the copy or beside it, and one dropped from it after.
        assert_eq!(leaves(d, &rebuilt("(id, email, handle) select id, email, nick"), users(&["id", "email", "handle"])), [""; 0]);
        assert_eq!(leaves(d, &rebuilt("(id, email, handle) select *"), users(&["id", "email", "handle"])), [""; 0]);
        assert_eq!(leaves(d, &rebuilt("select *"), users(&["id", "email", "handle"])), [""; 0]);
        assert_eq!(leaves(d, "create table _users as select id, email, nick as handle from users; drop table users; alter table _users rename to users;", users(&["id", "email", "handle"])), [""; 0]);
        assert_eq!(leaves(d, &format!("{}alter table users rename column nick to handle;", rebuilt("(id, email, nick) select id, email, nick")), users(&["id", "email", "handle"])), [""; 0]);
        assert_eq!(leaves(d, &format!("alter table users rename column nick to handle; {}", rebuilt("(id, email, handle) select id, email, handle")), users(&["id", "email", "handle"])), [""; 0]);
        assert_eq!(leaves(d, &format!("{}alter table users drop column nick;", rebuilt("(id, email, nick) select id, email, nick")), users(&["id", "email"])), ["column users.nick"]);
        // Made a generated column, it is still there.
        let mut made = users(&whole);
        made[0].columns[2].stored = false;
        assert_eq!(leaves(d, &rebuilt("(id, email) select id, email"), made), [""; 0]);
        // Rows kept only under another name, for a while or for good, leave the table dropped.
        for kept in ["create temp table kept as", "create table kept as"] {
            assert_eq!(leaves(d, &format!("{kept} select id, email, nick from users; drop table users;"), vec![table("kept", &whole)]), ["table users"]);
        }
    }

    #[test]
    fn a_full_text_table_says_whose_rows_it_holds() {
        assert_eq!(content("create virtual table f using fts5(title, /* the text */ content = \"Notes\")").as_deref(), Some("notes"));
        assert_eq!(content("create virtual table f using fts5(title, content='')").as_deref(), Some(""));
        assert_eq!(content("create virtual table f using fts5(content, tokenize = 'porter')"), None);
        // One that indexes another's rows loses none of its own.
        let mut index = table("docs", &[]);
        index.own = false;
        let before = [index, table("docs_content", &["id"])];
        assert_eq!(unstated("drop table docs;", Dialect::Sqlite, &before, Some(&before[1..]), &[]), [""; 0]);
        assert_eq!(unstated("drop table docs; drop table docs_content;", Dialect::Sqlite, &before, Some(&[]), &[]), ["table docs_content"]);
    }

    #[test]
    fn a_table_made_again_with_none_of_its_columns_is_said_by_them_all() {
        let d = Dialect::Sqlite;
        let sql = |lines: &str| format!("{lines}\ncreate table _users (a integer); drop table users; alter table _users rename to users;");
        assert_eq!(leaves(d, &sql("-- loses data: users.id\n-- loses data: users.email\n-- loses data: users.nick"), vec![table("users", &["a"])]), [""; 0]);
        assert_eq!(leaves(d, &sql("-- loses data: users.id\n-- loses data: users.nick"), vec![table("users", &["a"])]), ["table users"]);
    }

    #[test]
    fn a_schema_dropped_takes_its_tables_where_the_statements_are_all_there_is() {
        let before = [table("audit.log", &["id"]), table("audit.events", &["id"]), table("users", &["id"])];
        let lost = |sql: &str| unstated(sql, Dialect::Postgres, &before, None, &[sql.to_string()]);
        assert_eq!(lost("drop schema if exists audit cascade"), ["table audit.log", "table audit.events"]);
        assert_eq!(lost("-- loses data: audit.log\n-- loses data: audit.events\ndrop schema audit cascade"), [""; 0]);
    }

    #[test]
    fn a_table_renamed_first_is_named_either_way() {
        for (d, after) in [(Dialect::Sqlite, None), (Dialect::Postgres, Some("people"))] {
            let sql = |line: &str| format!("-- loses data: {line}\nalter table users rename to people; alter table people drop column nick;");
            let mut now = table("people", &["id", "email"]);
            now.id = after.map_or("public.people", |_| "public.users").into();
            for line in ["people.nick", "users.nick", "people", "public.people.nick"] {
                assert_eq!(leaves(d, &sql(line), vec![now.clone()]), [""; 0], "{line}");
            }
            assert_eq!(leaves(d, &sql("posts"), vec![now]), ["column users.nick"]);
        }
    }

    #[test]
    fn a_name_with_dots_in_it_is_said_as_a_plan_writes_it() {
        for (d, lines) in [(Dialect::Sqlite, ["prices.unit.price", r#"prices."unit.price""#]), (Dialect::Mysql, ["prices.unit.price", "prices.`unit.price`"]), (Dialect::Sqlserver, ["prices.unit.price", "prices.[unit.price]"])] {
            let before = [table("prices", &["id", "unit.price"])];
            let after = [table("prices", &["id"])];
            for line in lines {
                let sql = format!("-- loses data: {line}\nalter table prices drop column {};", quoted("unit.price", d));
                let after = (d != Dialect::Mysql).then_some(after.as_slice());
                assert_eq!(unstated(&sql, d, &before, after, std::slice::from_ref(&sql)), [""; 0], "{line}");
            }
        }
    }

    #[test]
    fn a_name_with_no_schema_is_the_one_it_means() {
        let before = [table("audit.users", &["id"]), table("users", &["id"]), table("audit.log", &["id"])];
        let lost = |sql: &str, after: &[Table]| unstated(sql, Dialect::Postgres, &before, Some(after), &[sql.to_string()]);
        assert_eq!(lost("-- loses data: users", &[table("audit.log", &["id"])]), ["table audit.users"]);
        assert_eq!(lost("-- loses data: log", &[table("audit.users", &["id"]), table("users", &["id"])]), [""; 0]);
        assert_eq!(lines(&lost("", &[])), ["-- loses data: audit.users", "-- loses data: users", "-- loses data: audit.log"]);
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
