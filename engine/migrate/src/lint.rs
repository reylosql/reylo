//! The rules a schema change is held to: a table with no primary key, a counter narrower than bigint,
//! a foreign key no index serves, on SQLite one whose table isn't there, on Postgres a `timestamp`
//! with no time zone and a `json` column, and an index that repeats another. Each is read from the
//! database's own catalog, so the rule says what the database holds, never what a statement's text
//! looks like. A change is held to what it adds: the findings after it that weren't there before
//! ([`added`]), so a schema that broke a rule before a project began never blocks one. Structural
//! findings are refused, type preferences are warnings. `--allow` accepts the current change,
//! `migrate.allow` silences rules project-wide. A file's `-- allow: <rule>` lines name only the
//! rules the change needed to allow.

use crate::catalog;
use crate::db::Db;
use crate::{Dialect, Error};
use std::collections::BTreeMap;

// The CLI watches its project files and reads the declaration and the exceptions from one
// snapshot on each save. The command line's --allow, unlike those exceptions, lasts until exit.
type Inputs = (Option<Vec<String>>, Option<(String, std::collections::HashMap<String, String>)>);
type Reload = fn(&crate::Options, &mut Vec<std::path::PathBuf>) -> Result<(Option<std::sync::Arc<crate::Declared>>, Inputs), String>;
pub(crate) type Watch = (Vec<std::path::PathBuf>, Reload);

// Only commands the CLI runs opt in. Keep both sources of exceptions out of the public
// Options and Choices literals, including those of hosts built without the CLI.
struct Rules {
    project: Option<Vec<String>>,
    allow: bool,
    watch: Option<Watch>,
}

tokio::task_local! {
    static RULES: Rules;
}

pub async fn with_schema_rules<F: std::future::Future>(project: Option<Vec<String>>, allow: bool, watch: Option<Watch>, run: F) -> F::Output {
    RULES.scope(Rules { project, allow, watch }, run).await
}

pub(crate) fn watch() -> Option<Watch> {
    RULES.try_with(|rules| rules.watch.clone()).ok().flatten()
}

pub fn schema_rule_names() -> impl Iterator<Item = &'static str> {
    Rule::ALL.into_iter().map(Rule::name)
}

pub(crate) fn allowed() -> bool {
    RULES.try_with(|rules| rules.allow).unwrap_or(false)
}

/// A rule a schema change is held to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Rule {
    MissingPrimaryKey,
    IntKey,
    UnindexedForeignKey,
    MissingReferencedTable,
    TimestampWithoutTimeZone,
    JsonNotJsonb,
    DuplicateIndex,
}

impl Rule {
    pub const ALL: [Rule; 7] = [Rule::MissingPrimaryKey, Rule::IntKey, Rule::UnindexedForeignKey, Rule::MissingReferencedTable, Rule::TimestampWithoutTimeZone, Rule::JsonNotJsonb, Rule::DuplicateIndex];

    /// Its name, as `migrate.allow` and a file's `-- allow:` line write it.
    pub fn name(self) -> &'static str {
        match self {
            Rule::MissingPrimaryKey => "missing-primary-key",
            Rule::IntKey => "int-key",
            Rule::UnindexedForeignKey => "unindexed-foreign-key",
            Rule::MissingReferencedTable => "missing-referenced-table",
            Rule::TimestampWithoutTimeZone => "timestamp-without-time-zone",
            Rule::JsonNotJsonb => "json-not-jsonb",
            Rule::DuplicateIndex => "duplicate-index",
        }
    }

    pub fn named(name: &str) -> Option<Rule> {
        Rule::ALL.into_iter().find(|r| r.name() == name)
    }

    pub(crate) fn blocks(self) -> bool {
        match self {
            Rule::MissingPrimaryKey | Rule::IntKey | Rule::UnindexedForeignKey | Rule::MissingReferencedTable | Rule::DuplicateIndex => true,
            Rule::TimestampWithoutTimeZone | Rule::JsonNotJsonb => false,
        }
    }

    /// What a change adds that breaks it, as a title's object.
    pub(crate) fn one(self) -> &'static str {
        match self {
            Rule::MissingPrimaryKey => "a table with no primary key",
            Rule::IntKey => "an auto-numbered key narrower than bigint",
            Rule::UnindexedForeignKey => "a foreign key with no matching index",
            Rule::MissingReferencedTable => "a foreign key to a missing table",
            Rule::TimestampWithoutTimeZone => "a timestamp without a time zone",
            Rule::JsonNotJsonb => "a json column",
            Rule::DuplicateIndex => "a redundant index",
        }
    }

    pub(crate) fn plural(self) -> &'static str {
        match self {
            Rule::MissingPrimaryKey => "tables with no primary key",
            Rule::IntKey => "auto-numbered keys narrower than bigint",
            Rule::UnindexedForeignKey => "foreign keys with no matching index",
            Rule::MissingReferencedTable => "foreign keys to missing tables",
            Rule::TimestampWithoutTimeZone => "timestamps without a time zone",
            Rule::JsonNotJsonb => "json columns",
            Rule::DuplicateIndex => "redundant indexes",
        }
    }

    /// Why it matters, a sentence.
    pub(crate) fn why(self) -> &'static str {
        match self {
            Rule::MissingPrimaryKey => "A table with no primary key lacks a default row identity for logical replication and tools that require one.",
            Rule::IntKey => "Auto-numbered columns narrower than bigint can exhaust their range, and widening one later can rewrite the table while blocking writes.",
            Rule::UnindexedForeignKey => "Without a matching index, deleting or updating a referenced row can scan the referencing table.",
            Rule::MissingReferencedTable => "With foreign keys on, inserts into the referencing table fail with \"no such table\", and dropping a table can delete the rows that still reference it.",
            Rule::TimestampWithoutTimeZone => "Postgres stores timestamp without a time zone, which fits local wall time but does not record an instant.",
            Rule::JsonNotJsonb => "Postgres json preserves exact input text, while jsonb parses once and supports indexing and operators.",
            Rule::DuplicateIndex => "A redundant non-unique index adds write overhead without helping queries another index already covers.",
        }
    }

    /// What to change in the schema instead.
    pub(crate) fn fix(self) -> &'static str {
        match self {
            Rule::MissingPrimaryKey => "Add a primary key",
            Rule::IntKey => "Use bigint",
            Rule::UnindexedForeignKey => "Add a matching index on the key columns",
            Rule::MissingReferencedTable => "Fix or remove the reference",
            Rule::TimestampWithoutTimeZone => "Use timestamptz",
            Rule::JsonNotJsonb => "Use jsonb",
            Rule::DuplicateIndex => "Drop the redundant index",
        }
    }
}

/// A rule a schema breaks, and where.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Found {
    pub rule: Rule,
    /// The same as the person reads it: `events`, `orders.user_id → users`, `users.id`.
    pub shown: String,
}

/// A cross-database identity, in the diff planner's spelling. Keep components separate:
/// renaming a table changes both ends of a self-reference, not a column of the same name.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Subject {
    table: String,
    columns: Vec<String>,
    parent: Option<String>,
    referenced: Vec<String>,
    expression: Vec<Part>,
    predicate: Vec<Part>,
    // The non-column parts of the key and which surplus copy it is, never a name.
    index: Option<(String, usize)>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Column(String),
    Text(String),
}

impl Subject {
    // The same column can appear in a key, its filter, and both ends of a self-reference.
    fn map_columns(&mut self, mut edit: impl FnMut(&str, &mut String) -> Option<()>) -> Option<()> {
        for c in &mut self.columns {
            edit(&self.table, c)?;
        }
        for part in self.expression.iter_mut().chain(&mut self.predicate) {
            if let Part::Column(c) = part {
                edit(&self.table, c)?;
            }
        }
        if let Some(parent) = &self.parent {
            for c in &mut self.referenced {
                edit(parent, c)?;
            }
        }
        Some(())
    }
}

#[derive(Clone, Default)]
pub(crate) struct Observation {
    shown: String,
    // How SQLite got the target columns, not part of their identity.
    implicit_pk: bool,
    // Whether the referenced table isn't there, so no index can match: a later file may make it.
    unmade: bool,
}

pub(crate) type Findings = BTreeMap<(Rule, Subject), Observation>;

/// Follow only findings that survive each step. None means it was already there before
/// the first file, not that every object ever made under that name is exempt.
pub(crate) struct Change {
    current: BTreeMap<(Rule, Subject), (Option<usize>, Observation)>,
}

impl Change {
    pub(crate) fn new(before: Findings) -> Self {
        Self { current: before.into_iter().map(|(key, row)| (key, (None, row))).collect() }
    }

    /// A database-confirmed rename (or a drop, for None) where the catalog has no object ids.
    pub(crate) fn follow(&mut self, table: &str, column: Option<&str>, new: Option<&str>) {
        self.current = std::mem::take(&mut self.current).into_iter().filter_map(|((rule, mut key), origin)| {
            if let Some(column) = column {
                key.map_columns(|owner, c| {
                    if owner == table && c == column {
                        *c = new?.to_string();
                    }
                    Some(())
                })?;
            } else {
                if key.table == table {
                    key.table = new?.to_string();
                }
                if key.parent.as_deref() == Some(table) {
                    key.parent = Some(new?.to_string());
                }
            }
            Some(((rule, key), origin))
        }).collect();
    }

    pub(crate) fn step(&mut self, file: usize, after: Findings) {
        self.current = after.into_iter().map(|(key, row)| {
            // SQLite lets a child precede its parent. Only a reference with no
            // column list can resolve a previously unknown primary key. Once
            // resolved, a change of target is a new finding as usual.
            let previous = self.current.get(&key).or_else(|| {
                if !row.implicit_pk || key.1.referenced.is_empty() {
                    return None;
                }
                let mut forward = key.clone();
                forward.1.referenced.clear();
                self.current.get(&forward)
            });
            (key, (previous.map_or(Some(file), |(origin, _)| *origin), row))
        }).collect();
    }

    pub(crate) fn added(self) -> impl Iterator<Item = (usize, Found)> {
        self.current.into_iter().filter(|(_, (_, row))| !row.unmade).filter_map(|((rule, _), (file, row))| Some((file?, Found { rule, shown: row.shown })))
    }
}

/// The planner's table renames run before its column renames. Apply both to the old
/// findings only; a new violation on an otherwise unchanged object must still be caught.
pub(crate) fn added(before: Findings, after: Findings, tables: &[(String, String, bool)], columns: &BTreeMap<String, String>) -> Vec<Found> {
    let mut change = Change::new(before);
    for (old, new, _) in tables {
        change.follow(old.trim_start_matches("table "), None, Some(new.trim_start_matches("table ")));
    }
    change.current = change.current.into_iter().filter_map(|((rule, mut key), origin)| {
        key.map_columns(|owner, c| {
            let prefix = format!("column {owner}.");
            if let Some(new) = columns.get(&format!("{prefix}{c}")).and_then(|id| id.strip_prefix(&prefix)) {
                *c = new.to_string();
            }
            Some(())
        })?;
        Some(((rule, key), origin))
    }).collect();
    change.step(0, after);
    change.added().map(|(_, f)| f).collect()
}

/// What a migration's file states in its comments, one `-- <key>: <value>` line each: the rules it
/// allows, the tables it blocks writes to. Reylo writes each at the file's top, and one is read
/// wherever it stands, since a `set` a person adds goes above it.
pub(crate) fn stated<'a>(sql: &'a str, key: &str, d: Dialect) -> Vec<&'a str> {
    crate::sql::line_comments(sql, d).into_iter().filter_map(|l| l.strip_prefix("-- ")?.strip_prefix(key)?.strip_prefix(':')).map(str::trim).collect()
}

/// The line that states it.
pub(crate) fn stating(key: &str, value: &str) -> String {
    format!("-- {key}: {value}")
}

/// The rules a migration's file allows.
pub(crate) fn allowed_in(sql: &str, d: Dialect) -> Vec<Rule> {
    stated(sql, "allow", d).into_iter().filter_map(Rule::named).collect()
}

/// The line that allows `rule` in a migration's file.
pub(crate) fn allow_line(rule: Rule) -> String {
    stating("allow", rule.name())
}

/// Within a single replay Postgres and SQL Server keep object ids over renames and
/// schema moves. Across databases an id means nothing: use the planner's names.
pub(crate) async fn read(db: &mut Db, replay: bool) -> Result<Findings, Error> {
    let enabled = |rule: Rule| RULES.try_with(|rules| rules.project.as_ref().is_some_and(|names| !names.iter().any(|name| name == rule.name()))).unwrap_or(false);
    if !Rule::ALL.into_iter().any(enabled) {
        return Ok(Findings::new());
    }
    let queries: Vec<(Rule, String)> = match db.dialect() {
        Dialect::Postgres => postgres(replay),
        Dialect::Mysql => mysql(&catalog::mysql_tool_tables(db).await?),
        Dialect::Sqlite => sqlite(db.is_turso()),
        Dialect::Sqlserver => sqlserver(),
    };
    let mut out = Findings::new();
    let mut copies = BTreeMap::<(Subject, String), BTreeMap<String, String>>::new();
    for (rule, sql) in queries {
        if !enabled(rule) {
            continue;
        }
        for r in db.rows(&sql).await? {
            if rule == Rule::UnindexedForeignKey && db.dialect() == Dialect::Sqlite && sqlite_lookup(db, &r).await? {
                continue;
            }
            let shown = r.text("shown").to_string();
            let name = |s: &str| match db.dialect() {
                Dialect::Sqlite => s.to_ascii_lowercase(),
                Dialect::Sqlserver => crate::diff::sqlserver::ident(s),
                _ => s.to_string(),
            };
            let table = |schema: &str, t: &str| match r.get(schema) {
                Some(ns) if ns != r.text("own_schema") => format!("{}.{}", name(ns), name(t)),
                _ => name(t),
            };
            let physical = r.get("physical").filter(|_| replay);
            let mut key = if let Some(id) = physical {
                Subject { table: id.to_string(), ..Default::default() }
            } else {
                let names = |json: &str| -> Result<Vec<String>, Error> {
                    Ok(serde_json::from_str::<Vec<String>>(json).map_err(|e| Error::new(e.to_string()))?.iter().map(|s| name(s)).collect())
                };
                let columns = match r.get("cols_json") {
                    Some(json) => names(json)?,
                    None => r.get("col_name").map(name).into_iter().collect(),
                };
                let referenced = r.get("ref_json").map(names).transpose()?.unwrap_or_default();
                Subject { table: table("ns", r.text("tbl")), columns, parent: r.get("parent_name").map(|p| table("parent_ns", p)), referenced, ..Default::default() }
            };
            // An index can match several peers. Count it once, but keep distinct
            // surplus copies: adding a third index is another finding.
            let entry = if rule == Rule::DuplicateIndex {
                if !index_terms(&mut key, db.dialect(), &r, physical.is_some())? {
                    continue;
                }
                copies.entry((key, r.text("attrs").to_string())).or_default().entry(r.text("idx").to_string()).or_default()
            } else {
                let row = out.entry((rule, key)).or_default();
                row.implicit_pk |= r.flag("implicit_pk");
                row.unmade |= r.flag("unmade");
                &mut row.shown
            };
            if entry.is_empty() || shown < *entry {
                *entry = shown;
            }
        }
    }
    // Renaming an index can switch which peer sorts last. Only the definition
    // and the number of redundant indexes survive a change of spelling.
    for ((mut key, attrs), names) in copies {
        for (n, shown) in names.into_values().enumerate() {
            key.index = Some((attrs.clone(), n));
            out.insert((Rule::DuplicateIndex, key.clone()), Observation { shown, ..Default::default() });
        }
    }
    Ok(out)
}

// A catalog prints column names in expressions and filters. Keep the columns
// separate from the surrounding SQL so a rename follows them, not a literal,
// function, type or collation that happens to have the same spelling.
fn index_terms(key: &mut Subject, d: Dialect, row: &crate::db::Row, physical: bool) -> Result<bool, Error> {
    use crate::sql::{tokenize, TokenKind};
    let Some(refs) = row.get("refs") else { return Ok(true) };
    let refs: BTreeMap<String, String> = serde_json::from_str(refs).map_err(|e| Error::new(e.to_string()))?;
    let terms = |sql: &str| {
        let tokens = tokenize(sql, d);
        // SQLite stores the entire CREATE INDEX. Compare from the key list,
        // leaving out the index and table names.
        let tokens = if d == Dialect::Sqlite {
            &tokens[tokens.iter().position(|t| t.text == "(").unwrap_or(tokens.len())..]
        } else {
            &tokens[..]
        };
        tokens.iter().enumerate().map(|(i, t)| {
            let name = match d {
                Dialect::Sqlite => crate::diff::sqlite::name_of(t),
                _ => matches!(t.kind, TokenKind::Word | TokenKind::Quoted).then(|| t.text.clone()),
            };
            let prior = i.checked_sub(1).map(|j| &tokens[j]);
            if !tokens.get(i + 1).is_some_and(|n| matches!(n.text.as_str(), "(" | "."))
                && !prior.is_some_and(|p| p.text == "::" || matches!(p.upper().as_str(), "COLLATE" | "AS"))
            {
                if let Some((name, id)) = name.as_ref().and_then(|n| refs.get_key_value(n)) {
                    return Part::Column(if physical {
                        id.clone()
                    } else if d == Dialect::Sqlserver {
                        crate::diff::sqlserver::ident(&name[1..name.len() - 1].replace("]]", "]"))
                    } else {
                        name.clone()
                    });
                }
            }
            Part::Text(t.text.clone())
        }).collect::<Vec<_>>()
    };
    key.expression = terms(row.text("expr"));
    key.predicate = terms(row.text("predicate"));
    Ok(d != Dialect::Sqlite || !key.expression.is_empty() && key.expression == terms(row.text("peer")))
}

fn postgres(replay: bool) -> Vec<(Rule, String)> {
    let relations = format!(
        "c.relkind in ('r', 'p') and {} and {} and {} and {}",
        catalog::user_ns(), catalog::pg_not_history("c"), catalog::not_extension("pg_class", "c"), catalog::project_relation("c", "n")
    );
    let tables = format!("{relations} and not c.relispartition");
    let column = |types: &str| {
        format!(
            "select format('%I.%I', n.nspname, c.relname) as tbl, quote_ident(a.attname) as col_name,
                    format('%s.%s', c.oid, a.attnum) as physical, format('%s.%I', c.oid::regclass, a.attname) as shown
             from pg_attribute a join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace
             where {tables} and a.attnum > 0 and not a.attisdropped and a.atttypid in ({types})"
        )
    };
    vec![
        (
            Rule::MissingPrimaryKey,
            format!(
                "select format('%I.%I', n.nspname, c.relname) as tbl, c.oid::text as physical, format('%s', c.oid::regclass) as shown
                 from pg_class c join pg_namespace n on n.oid = c.relnamespace
                 where {tables} and not exists (select from pg_constraint k where k.conrelid = c.oid and k.contype = 'p')"
            ),
        ),
        (
            Rule::IntKey,
            format!(
                "{} and (a.attidentity <> '' or exists (select from pg_attrdef d where d.adrelid = a.attrelid and d.adnum = a.attnum and pg_get_expr(d.adbin, d.adrelid) like 'nextval(%'))",
                column("'int2'::regtype, 'int4'::regtype")
            ),
        ),
        (
            Rule::UnindexedForeignKey,
            // Follow the copies on both sides: the action runs on a referenced leaf and
            // looks in every referencing leaf, whose column numbers can differ. Only replay
            // carries changes to internal trigger state; a diff creates the actions enabled.
            // Postgres compares parameter = column. The reverse operator must search the
            // index's own input type, not a value cast to another type in the same family.
            // A nondefault collation on the parameter's type or the column wins over the
            // default. The parameter doesn't inherit the referenced column's COLLATE.
            format!(
                "with recursive fk(root, id, child, parent, cols) as (
                   select oid, oid, conrelid, confrelid, conkey from pg_constraint where contype = 'f' and conparentid = 0
                   union all
                   select f.root, k.oid, k.conrelid, k.confrelid, k.conkey from pg_constraint k join fk f on k.conparentid = f.id
                 )
                 select format('%I.%I', n.nspname, c.relname) as tbl, cols.cols_json, format('%I.%I', pn.nspname, p.relname) as parent_name,
                   (select json_agg(quote_ident(a.attname) order by x.n)::text from unnest(k.confkey) with ordinality x(num, n)
                    join pg_attribute a on a.attrelid = k.confrelid and a.attnum = x.num) as ref_json,
                   format('%s:%s:%s:%s', c.oid, k.conkey, p.oid, k.confkey) as physical,
                   format('%s (%s) → %s', c.oid::regclass, cols.names, k.confrelid::regclass) as shown
                 from pg_constraint k join pg_class c on c.oid = k.conrelid join pg_namespace n on n.oid = c.relnamespace
                 join pg_class p on p.oid = k.confrelid join pg_namespace pn on pn.oid = p.relnamespace
                 cross join lateral (select string_agg(quote_ident(a.attname), ', ' order by x.n) as names, json_agg(quote_ident(a.attname) order by x.n)::text as cols_json,
                     array_agg(format('(%I IS NOT NULL)', a.attname)) as predicates
                   from unnest(k.conkey) with ordinality x(num, n) join pg_attribute a on a.attrelid = k.conrelid and a.attnum = x.num) cols
                 where k.contype = 'f' and k.conparentid = 0 and {relations}
                   and exists (select from fk f join pg_class r on r.oid = f.parent
                     join pg_trigger t on t.tgconstraint = f.id and t.tgrelid = f.parent
                     where f.root = k.oid and r.relkind = 'r' and (not {replay} or t.tgenabled in ('O', 'A'))
                       and t.tgfoid not in ('pg_catalog.\"RI_FKey_check_ins\"'::regproc, 'pg_catalog.\"RI_FKey_check_upd\"'::regproc))
                   and exists (select from fk f join pg_class r on r.oid = f.child
                     where f.root = k.oid and f.parent = k.confrelid and r.relkind = 'r'
                       and not exists (select from pg_index i where i.indrelid = f.child and i.indisvalid
                         and (i.indpred is null or pg_get_expr(i.indpred, i.indrelid) = any(cols.predicates))
                         and i.indnkeyatts >= cardinality(f.cols)
                         and (i.indkey::int2[])[0:cardinality(f.cols) - 1] @> f.cols
                         and (select count(*) from generate_series(0, cardinality(f.cols) - 1) x(pos)
                           join pg_attribute a on a.attrelid = i.indrelid and a.attnum = i.indkey[x.pos]
                           join pg_operator op on op.oid = k.conpfeqop[array_position(f.cols, a.attnum)]
                           join pg_opclass oc on oc.oid = i.indclass[x.pos]
                           join pg_amop m on m.amopfamily = oc.opcfamily and m.amopopr = op.oprcom and m.amoppurpose = 's' and m.amoplefttype = oc.opcintype
                           join pg_attribute pa on pa.attrelid = k.confrelid and pa.attnum = k.confkey[array_position(f.cols, a.attnum)]
                           join pg_type pt on pt.oid = pa.atttypid
                           where i.indcollation[x.pos] = case
                             when pt.typcollation = 'pg_catalog.\"default\"'::regcollation then a.attcollation
                             when a.attcollation = 'pg_catalog.\"default\"'::regcollation or a.attcollation = pt.typcollation then pt.typcollation
                           end) = cardinality(f.cols)))"
            ),
        ),
        (Rule::TimestampWithoutTimeZone, column("'timestamp'::regtype, 'timestamp[]'::regtype")),
        (Rule::JsonNotJsonb, column("'json'::regtype, 'json[]'::regtype")),
        (
            Rule::DuplicateIndex,
            // Of two indexes with the same columns, operator classes, order, expressions, predicate
            // and method, flag a plain one beside a unique one, else the later plain name.
            // Only the plain one can be redundant. How a unique one treats nulls when
            // enforcing uniqueness doesn't change which keys it can look up.
            format!(
                "select format('%I.%I', n.nspname, c.relname) as tbl, x.relname as idx,
                   format('%s:%s', c.oid, i.indkey) as physical, format('%s, as %s', i.indexrelid::regclass, j.indexrelid::regclass) as shown,
                   (select json_agg(coalesce(quote_ident(a.attname), '') order by k.pos)::text
                    from unnest(i.indkey) with ordinality k(num, pos) left join pg_attribute a on a.attrelid = c.oid and a.attnum = k.num) as cols_json,
                   pg_get_expr(i.indexprs, c.oid) as expr, pg_get_expr(i.indpred, c.oid) as predicate,
                   case when i.indexprs is not null or i.indpred is not null then
                     (select json_object_agg(quote_ident(a.attname), a.attnum::text)::text from pg_attribute a
                      where a.attrelid = c.oid and a.attnum > 0 and not a.attisdropped) end as refs,
                   json_build_array(am.amname, i.indnkeyatts, i.indoption::text,
                     (select json_agg(json_build_array(ns.nspname, op.opcname, cn.nspname, co.collname) order by k.pos)
                      from generate_series(0, i.indnkeyatts - 1) k(pos)
                      join pg_opclass op on op.oid = i.indclass[k.pos] join pg_namespace ns on ns.oid = op.opcnamespace
                      left join pg_collation co on co.oid = i.indcollation[k.pos] left join pg_namespace cn on cn.oid = co.collnamespace))::text as attrs
                 from pg_index i join pg_class x on x.oid = i.indexrelid join pg_class c on c.oid = i.indrelid join pg_namespace n on n.oid = c.relnamespace
                 join pg_am am on am.oid = x.relam
                 join pg_index j on j.indrelid = i.indrelid and j.indexrelid <> i.indexrelid
                   and j.indnkeyatts = i.indnkeyatts and j.indkey = i.indkey and j.indclass = i.indclass and j.indcollation = i.indcollation
                   and j.indoption::text = i.indoption::text and not i.indisexclusion and not j.indisexclusion and i.indisvalid and j.indisvalid
                   and coalesce(pg_get_expr(j.indexprs, j.indrelid), '') = coalesce(pg_get_expr(i.indexprs, i.indrelid), '')
                   and coalesce(pg_get_expr(j.indpred, j.indrelid), '') = coalesce(pg_get_expr(i.indpred, i.indrelid), '')
                 join pg_class y on y.oid = j.indexrelid and y.relam = x.relam
                 where {tables} and not i.indisunique and (j.indisunique or x.relname > y.relname)"
            ),
        ),
    ]
}

fn mysql(tools: &[String]) -> Vec<(Rule, String)> {
    let own = catalog::mysql_project("table_name", tools);
    // Compare complete key parts, never a prefix truncated at group_concat_max_len.
    let indexes = "select table_name as t, index_name as i, non_unique as nu, index_type as ty,
           group_concat(json_quote(column_name) order by seq_in_index separator ',') as names,
           group_concat(concat_ws(':', coalesce(sub_part, ''), coalesce(collation, _utf8mb4'')) order by seq_in_index separator ',') as attrs
         from information_schema.statistics where table_schema = database() and is_visible = _utf8mb4'YES' and index_type = 'BTREE'
         group by table_name, index_name, non_unique, index_type
         having count(column_name) = count(*) and octet_length(names) < @@group_concat_max_len and octet_length(attrs) < @@group_concat_max_len";
    vec![
        (
            Rule::MissingPrimaryKey,
            format!(
                "select t.table_name as tbl, t.table_name as shown from information_schema.tables t
                 where t.table_schema = database() and t.table_type = 'BASE TABLE' and {own}
                   and t.table_name not in (select table_name from information_schema.table_constraints where table_schema = database() and constraint_type = 'PRIMARY KEY')"
            ),
        ),
        (
            Rule::IntKey,
            format!(
                "select table_name as tbl, column_name as col_name, concat(table_name, '.', column_name) as shown from information_schema.columns
                 where table_schema = database() and extra like _utf8mb4'%auto_increment%' and data_type in ('tinyint', 'smallint', 'mediumint', 'int') and {own}"
            ),
        ),
        (
            Rule::DuplicateIndex,
            format!(
                "select i.t as tbl, i.i as idx, concat('[', i.names, ']') as cols_json, i.attrs, concat(i.i, ', as ', j.i) as shown from ({indexes}) i join ({indexes}) j
                   on j.t = i.t and j.i <> i.i and cast(j.names as binary) = cast(i.names as binary) and j.attrs = i.attrs and j.ty = i.ty
                 where {} and i.nu = 1 and (j.nu = 0 or i.i > j.i)",
                catalog::mysql_project("i.t", tools)
            ),
        ),
    ]
}

// Ask SQLite whether the key comparison can seek, without running it. The parent goes
// first (its collation wins), CROSS JOIN keeps the child on the inside, and likelihood
// asks for a selective lookup even if ANALYZE saw only a handful of distinct values.
// An automatic index, built by scanning the table, or a skip-scan isn't a key lookup.
async fn sqlite_lookup(db: &mut Db, key: &crate::db::Row) -> Result<bool, Error> {
    use crate::keys::quoted;
    let pairs: Vec<(String, Option<String>)> = serde_json::from_str(key.text("pairs")).map_err(|e| Error::new(e.to_string()))?;
    let mut tests = Vec::new();
    for (from, to) in &pairs {
        // A later file may still create the parent.
        let Some(to) = to else { return Ok(false) };
        let (parent, child) = (quoted(to), quoted(from));
        // Turso's own planner needs the non-null condition explicit for a partial index.
        tests.push(if db.is_turso() { format!("p.{parent} = c.{child} and c.{child} is not null") } else { format!("likelihood(p.{parent} = c.{child}, 0.0)") });
    }
    let sql = format!("explain select 1 from main.{} as p not indexed cross join main.{} as c where {}", quoted(key.text("parent_name")), quoted(key.text("tbl")), tests.join(" and "));
    let ops = db.rows(&sql).await?;
    if ops.iter().any(|op| matches!(op.text("opcode"), "OpenAutoindex" | "SeekGT" | "SeekLT")) {
        return Ok(false);
    }
    Ok(ops.iter().enumerate().any(|(i, op)| match op.text("opcode") {
        "SeekRowid" => pairs.len() == 1,
        // Turso writes the key register range in the comment instead of its width in P4.
        "SeekGE" | "SeekLE" if db.is_turso() => op.text("p3").parse::<usize>().is_ok_and(|first| op.text("comment") == format!("key=[{first}..{}]", first + pairs.len() - 1)),
        "SeekGE" | "SeekLE" => {
            let (Ok(first), Ok(width)) = (op.text("p3").parse::<usize>(), op.text("p4").parse::<usize>()) else { return false };
            if width < pairs.len() {
                return false;
            }
            // SQLite may bind a column twice, e.g. an INTEGER PRIMARY KEY and the
            // implicit rowid at the end of its index. Count distinct inputs, not
            // registers: an index on (x, x) doesn't cover (x, y).
            let mut inputs = BTreeMap::new();
            for load in &ops[..i] {
                let (reg, source) = match load.text("opcode") {
                    "Column" => (load.text("p3"), load.text("p2")),
                    "Rowid" => (load.text("p2"), "rowid"),
                    _ => continue,
                };
                if let Ok(n) = reg.parse::<usize>() {
                    if (first..first + width).contains(&n) {
                        inputs.insert(n, (load.text("p1"), source));
                    }
                }
            }
            let distinct = inputs.values().collect::<std::collections::BTreeSet<_>>().len();
            width - inputs.len() + distinct == pairs.len()
        }
        _ => false,
    }))
}

fn sqlite(turso: bool) -> Vec<(Rule, String)> {
    // Turso's own engine doesn't take the optional schema argument to a pragma.
    let main = if turso { "" } else { ", 'main'" };
    let tables = format!("select name from pragma_table_list where schema = 'main' and type = 'table' and {}", catalog::sqlite_project("name"));
    // The pragma has no expression or predicate text. For those candidates
    // compare the stored definitions as well, before counting a duplicate.
    let indexes = format!(
        "select t.name as t, l.name as i, l.\"unique\" as u, l.origin as o, l.partial as p,
           (select json_group_array(v) from (select coalesce(x.name, '') as v from pragma_index_xinfo(l.name) x where x.key = 1 order by x.seqno)) as names,
           (select group_concat(v, ',') from (select x.\"desc\" || ' ' || hex(x.coll) as v from pragma_index_xinfo(l.name) x where x.key = 1 order by x.seqno)) as attrs,
           (select count(*) from pragma_index_xinfo(l.name) x where x.key = 1 and x.name is null) as exprs
         from ({tables}) t, pragma_index_list(t.name) l"
    );
    // Explicit targets are known even before the parent exists. Keep
    // the actual lookup separate: it needs the resolved columns.
    let keys = format!(
        "with fk as (select t.name as tbl, f.id, f.\"from\" as col, f.\"table\" as parent, f.\"to\" as declared, p.name as target
           from ({tables}) t cross join pragma_foreign_key_list(t.name{main}) f
           left join pragma_table_xinfo(f.\"table\"{main}) p on case when f.\"to\" is null then p.pk = f.seq + 1 else p.name = f.\"to\" collate nocase end
           order by t.name, f.id, f.seq)
         select tbl, json_group_array(col) as cols_json, parent as parent_name, count(declared) = 0 as implicit_pk,
           lower(parent) not in (select lower(name) from pragma_table_list where schema = 'main') as unmade,
           case when count(declared) > 0 then json_group_array(declared) when count(target) = count(*) then json_group_array(target) end as ref_json,
           json_group_array(json_array(col, target)) as pairs,
           tbl || ' (' || group_concat(col, ', ') || ') → ' || parent as shown from fk group by tbl, id, parent"
    );
    vec![
        (Rule::MissingPrimaryKey, format!("select name as tbl, name as shown from ({tables}) t where not exists (select 1 from pragma_table_info(t.name) where pk > 0)")),
        // A table that `migrate.exclude` names, or another tool's, is never the project's to have.
        (Rule::MissingReferencedTable, format!("select tbl, cols_json, name as parent_name, shown from (select tbl, cols_json, parent_name as name, shown from ({keys}) where unmade) where {}", catalog::sqlite_project("name"))),
        (Rule::UnindexedForeignKey, keys),
        (
            Rule::DuplicateIndex,
            // Joined to itself, a WITH that isn't materialized reads every index again for each one.
            format!(
                "with ix as materialized ({indexes})
                 select i.t as tbl, i.i as idx, i.names as cols_json, i.attrs, i.i || ', as ' || j.i as shown,
                   case when i.exprs > 0 or i.p = 1 then (select json_group_object(lower(name), cast(cid as text)) from pragma_table_xinfo(i.t)) end as refs,
                   (select sql from main.sqlite_schema where type = 'index' and name = i.i) as expr,
                   (select sql from main.sqlite_schema where type = 'index' and name = j.i) as peer
                 from ix i join ix j on j.t = i.t and j.i <> i.i and j.names = i.names and j.attrs = i.attrs
                 where i.p = j.p and i.exprs = j.exprs
                   and i.u = 0 and (j.u = 1 or i.i > j.i)"
            ),
        ),
    ]
}

fn sqlserver() -> Vec<(Rule, String)> {
    let own = format!("t.is_ms_shipped = 0 and t.temporal_type <> 1 and {}", catalog::not_history("t.name"));
    // Each index's key columns in order, and its included columns, with its filter.
    let indexes = "select i.object_id as o, i.index_id as id, i.name as i, i.is_unique as u, i.type as ty, coalesce(i.filter_definition, '') as f,
           (select string_agg(cast(c.column_id as varchar(10)) + case when c.is_descending_key = 1 then 'd' else '' end, ',') within group (order by c.key_ordinal) from sys.index_columns c where c.object_id = i.object_id and c.index_id = i.index_id and c.is_included_column = 0) as cols,
           (select string_agg(cast(c.column_id as varchar(10)), ',') within group (order by c.column_id) from sys.index_columns c where c.object_id = i.object_id and c.index_id = i.index_id and c.is_included_column = 1) as inc
         from sys.indexes i where i.type in (1, 2) and i.is_disabled = 0 and i.is_hypothetical = 0";
    vec![
        (
            Rule::MissingPrimaryKey,
            format!(
                "select schema_name() as own_schema, s.name as ns, t.name as tbl, t.object_id as physical, t.name as shown from sys.tables t join sys.schemas s on s.schema_id = t.schema_id
                 where {own} and not exists (select 1 from sys.key_constraints k where k.parent_object_id = t.object_id and k.type = 'PK')"
            ),
        ),
        (
            Rule::IntKey,
            format!(
                "select schema_name() as own_schema, s.name as ns, t.name as tbl, c.name as col_name, concat(t.object_id, '.', c.column_id) as physical, t.name + '.' + c.name as shown
                 from sys.identity_columns c join sys.tables t on t.object_id = c.object_id join sys.schemas s on s.schema_id = t.schema_id join sys.types ty on ty.user_type_id = c.user_type_id
                 where {own} and ty.name in ('tinyint', 'smallint', 'int')"
            ),
        ),
        (
            Rule::UnindexedForeignKey,
            format!(
                "select schema_name() as own_schema, s.name as ns, t.name as tbl, '[' + cols.names + ']' as cols_json, '[' + cols.targets + ']' as ref_json,
                   concat(t.object_id, ':', cols.pairs, ':', k.referenced_object_id) as physical,
                   object_schema_name(k.referenced_object_id) as parent_ns, object_name(k.referenced_object_id) as parent_name,
                   t.name + ' (' + cols.shown + N') → ' + object_name(k.referenced_object_id) as shown
                 from sys.foreign_keys k join sys.tables t on t.object_id = k.parent_object_id join sys.schemas s on s.schema_id = t.schema_id
                 cross apply (select string_agg(N'\"' + string_escape(c.name, 'json') + N'\"', ',') within group (order by fc.constraint_column_id) as names,
                     string_agg(cast(N'\"' + string_escape(col_name(fc.referenced_object_id, fc.referenced_column_id), 'json') + N'\"' as nvarchar(max)), ',') within group (order by fc.constraint_column_id) as targets,
                     string_agg(concat(fc.parent_column_id, '.', fc.referenced_column_id), ',') within group (order by fc.constraint_column_id) as pairs,
                     string_agg(cast(c.name as nvarchar(max)), ', ') within group (order by fc.constraint_column_id) as shown
                   from sys.foreign_key_columns fc join sys.columns c on c.object_id = fc.parent_object_id and c.column_id = fc.parent_column_id where fc.constraint_object_id = k.object_id) cols
                 where {own} and k.is_disabled = 0 and not exists (select 1 from sys.indexes i where i.object_id = k.parent_object_id and i.is_disabled = 0 and i.is_hypothetical = 0 and i.type in (1, 2)
                   and (i.has_filter = 0 or exists (select 1 from sys.foreign_key_columns fc join sys.columns c on c.object_id = fc.parent_object_id and c.column_id = fc.parent_column_id
                        where fc.constraint_object_id = k.object_id and i.filter_definition = N'(' + quotename(c.name) + N' IS NOT NULL)'))
                   and (select count(*) from sys.index_columns ic join sys.foreign_key_columns fc on fc.constraint_object_id = k.object_id and fc.parent_column_id = ic.column_id
                        where ic.object_id = i.object_id and ic.index_id = i.index_id and ic.is_included_column = 0
                          and ic.key_ordinal <= (select count(*) from sys.foreign_key_columns where constraint_object_id = k.object_id))
                     = (select count(*) from sys.foreign_key_columns where constraint_object_id = k.object_id))"
            ),
        ),
        (
            Rule::DuplicateIndex,
            format!(
                "with ix as ({indexes})
                 select schema_name() as own_schema, s.name as ns, t.name as tbl, i.i as idx, concat(i.o, ':', i.cols, ':', i.inc) as physical,
                   '[' + parts.names + ']' as cols_json, concat(i.ty, ':', parts.flags) as attrs, i.i + ', as ' + j.i as shown, i.f as predicate,
                   case when i.f <> '' then (select N'{{' + string_agg(cast(N'\"' + string_escape(quotename(c.name), 'json') + N'\":\"' + cast(c.column_id as nvarchar(12)) + N'\"' as nvarchar(max)), ',') + N'}}'
                     from sys.columns c where c.object_id = i.o) end as refs
                 from ix i join ix j on j.o = i.o and j.id <> i.id and j.cols = i.cols and coalesce(j.inc, '') = coalesce(i.inc, '') and j.f = i.f and j.ty = i.ty
                 join sys.tables t on t.object_id = i.o join sys.schemas s on s.schema_id = t.schema_id
                 cross apply (select string_agg(cast(N'\"' + string_escape(c.name, 'json') + N'\"' as nvarchar(max)), ',') within group (order by k.is_included_column, k.key_ordinal, c.name) as names,
                     string_agg(case when k.is_included_column = 1 then 'i' when k.is_descending_key = 1 then 'd' else 'a' end, '') within group (order by k.is_included_column, k.key_ordinal, c.name) as flags
                   from sys.index_columns k join sys.columns c on c.object_id = k.object_id and c.column_id = k.column_id
                   where k.object_id = i.o and k.index_id = i.id) parts
                 where {own} and i.u = 0 and (j.u = 1 or i.i > j.i)"
            ),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_held_to_what_it_adds() {
        let f = |rule, key: &str| ((rule, Subject { table: key.to_string(), ..Default::default() }), Observation { shown: key.to_string(), ..Default::default() });
        let old = f(Rule::MissingPrimaryKey, "public.logs");
        let new = f(Rule::MissingPrimaryKey, "public.events");
        let temporary = f(Rule::UnindexedForeignKey, "public.events.user_id");
        let mut change = Change::new(Findings::from([old.clone()]));
        change.step(0, Findings::from([old.clone(), new.clone(), temporary]));
        change.step(1, Findings::from([new.clone()]));
        change.step(2, Findings::from([old, new, f(Rule::JsonNotJsonb, "public.events.payload")]));
        assert_eq!(change.added().collect::<Vec<_>>(), vec![
            (0, Found { rule: Rule::MissingPrimaryKey, shown: "public.events".into() }),
            (2, Found { rule: Rule::MissingPrimaryKey, shown: "public.logs".into() }),
            (2, Found { rule: Rule::JsonNotJsonb, shown: "public.events.payload".into() }),
        ]);
    }

    #[test]
    fn a_file_allows_a_rule_by_its_name() {
        let sql = "-- allow: missing-primary-key\n--allow: int-key\n  -- allow:  json-not-jsonb  \n-- allow: no-such-rule\ncreate table t (n int);";
        let allowed_in = |sql: &str| super::allowed_in(sql, Dialect::Postgres);
        assert_eq!(allowed_in(sql), vec![Rule::MissingPrimaryKey, Rule::JsonNotJsonb]);
        assert!(allowed_in("select $$\n-- allow: missing-primary-key\n$$;").is_empty());
        assert!(allowed_in("select '\n-- allow: missing-primary-key\n';").is_empty());
        assert!(allowed_in("/*\n-- allow: missing-primary-key\n*/").is_empty());
        // A setting written above the line leaves it read.
        assert_eq!(allowed_in("set local lock_timeout = '5s'; -- waits\r\n/* longer */ -- allow: int-key\r\ncreate table t (n int);"), vec![Rule::IntKey]);
        for rule in Rule::ALL {
            assert_eq!(allowed_in(&allow_line(rule)), vec![rule]);
            assert_eq!(Rule::named(rule.name()), Some(rule));
        }
    }
}
