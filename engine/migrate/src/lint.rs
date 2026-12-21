//! The rules a schema change is held to: a table with no primary key, a counter narrower than bigint,
//! a foreign key no index serves, and on Postgres a `timestamp` with no time zone and a `json`
//! column, and an index that repeats another. Each is read from the database's own catalog, so the
//! rule says what the database holds, never what a statement's text looks like. A change is held to
//! what it adds: the findings after it that weren't there before ([`added`]), so a schema that broke
//! a rule before a project began never blocks one. Structural findings are refused, type preferences
//! are warnings. Allow a rule with `--allow <rule>` for one migration or push, `migrate.allow` for every
//! one, and in a migration's file a line `-- allow: <rule>`, which `reylo migrate new --allow` writes
//! and the dry run reads.

use crate::catalog;
use crate::db::Db;
use crate::{Dialect, Error};
use std::collections::BTreeMap;

// Only commands the CLI runs opt in. Keep both sources of exceptions out of the public
// Options and Choices literals, including those of hosts built without the CLI.
tokio::task_local! {
    static RULES: (Vec<String>, Vec<String>);
}

pub async fn with_schema_rules<F: std::future::Future>(project: Vec<String>, change: Vec<String>, run: F) -> F::Output {
    RULES.scope((project, change), run).await
}

pub fn schema_rule_names() -> impl Iterator<Item = &'static str> {
    Rule::ALL.into_iter().map(Rule::name)
}

pub(crate) fn allowances() -> Vec<String> {
    RULES.try_with(|(_, change)| change.clone()).unwrap_or_default()
}

/// A rule a schema change is held to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Rule {
    MissingPrimaryKey,
    IntKey,
    UnindexedForeignKey,
    TimestampWithoutTimeZone,
    JsonNotJsonb,
    DuplicateIndex,
}

impl Rule {
    pub const ALL: [Rule; 6] = [Rule::MissingPrimaryKey, Rule::IntKey, Rule::UnindexedForeignKey, Rule::TimestampWithoutTimeZone, Rule::JsonNotJsonb, Rule::DuplicateIndex];

    /// Its name, as `--allow`, `migrate.allow` and a file's `-- allow:` line write it.
    pub fn name(self) -> &'static str {
        match self {
            Rule::MissingPrimaryKey => "missing-primary-key",
            Rule::IntKey => "int-key",
            Rule::UnindexedForeignKey => "unindexed-foreign-key",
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
            Rule::MissingPrimaryKey | Rule::IntKey | Rule::UnindexedForeignKey | Rule::DuplicateIndex => true,
            Rule::TimestampWithoutTimeZone | Rule::JsonNotJsonb => false,
        }
    }

    /// What a change adds that breaks it, as a title's object.
    pub(crate) fn one(self) -> &'static str {
        match self {
            Rule::MissingPrimaryKey => "a table with no primary key",
            Rule::IntKey => "an auto-numbered key narrower than bigint",
            Rule::UnindexedForeignKey => "a foreign key with no index",
            Rule::TimestampWithoutTimeZone => "a timestamp without a time zone",
            Rule::JsonNotJsonb => "a json column",
            Rule::DuplicateIndex => "a redundant index",
        }
    }

    pub(crate) fn plural(self) -> &'static str {
        match self {
            Rule::MissingPrimaryKey => "tables with no primary key",
            Rule::IntKey => "auto-numbered keys narrower than bigint",
            Rule::UnindexedForeignKey => "foreign keys with no index",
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
            Rule::UnindexedForeignKey => "Index its columns",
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
    index: Option<String>,
}

pub(crate) type Findings = BTreeMap<(Rule, Subject), String>;

/// Follow only findings that survive each step. None means it was already there before
/// the first file, not that every object ever made under that name is exempt.
pub(crate) struct Change {
    current: BTreeMap<(Rule, Subject), (Option<usize>, String)>,
}

impl Change {
    pub(crate) fn new(before: Findings) -> Self {
        Self { current: before.into_iter().map(|(key, shown)| (key, (None, shown))).collect() }
    }

    /// A database-confirmed rename (or a drop, for None) where the catalog has no object ids.
    pub(crate) fn follow(&mut self, table: &str, column: Option<&str>, new: Option<&str>) {
        self.current = std::mem::take(&mut self.current).into_iter().filter_map(|((rule, mut key), origin)| {
            if let Some(column) = column {
                if key.table == table {
                    for c in &mut key.columns {
                        if c == column {
                            *c = new?.to_string();
                        }
                    }
                }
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
        self.current = after.into_iter().map(|(key, shown)| {
            let origin = self.current.get(&key).map_or(Some(file), |(origin, _)| *origin);
            (key, (origin, shown))
        }).collect();
    }

    pub(crate) fn added(self) -> impl Iterator<Item = (usize, Found)> {
        self.current.into_iter().filter_map(|((rule, _), (file, shown))| Some((file?, Found { rule, shown })))
    }
}

/// The planner's table renames run before its column renames. Apply both to the old
/// findings only; a new violation on an otherwise unchanged object must still be caught.
pub(crate) fn added(before: Findings, after: Findings, tables: &[(String, String, bool)], columns: &BTreeMap<String, String>) -> Vec<Found> {
    let mut change = Change::new(before);
    for (old, new, _) in tables {
        change.follow(old.trim_start_matches("table "), None, Some(new.trim_start_matches("table ")));
    }
    change.current = change.current.into_iter().map(|((rule, mut key), origin)| {
        for c in &mut key.columns {
            let prefix = format!("column {}.", key.table);
            if let Some(new) = columns.get(&format!("{prefix}{c}")).and_then(|id| id.strip_prefix(&prefix)) {
                *c = new.to_string();
            }
        }
        ((rule, key), origin)
    }).collect();
    change.step(0, after);
    change.added().map(|(_, f)| f).collect()
}

/// The rules a migration's file allows, one `-- allow: <rule>` line each.
pub(crate) fn allowed_in(sql: &str) -> Vec<Rule> {
    sql.lines().map(str::trim).take_while(|l| l.is_empty() || l.starts_with("--")).filter_map(|l| l.strip_prefix("-- allow:")).filter_map(|r| Rule::named(r.trim())).collect()
}

/// The line that allows `rule` in a migration's file.
pub(crate) fn allow_line(rule: Rule) -> String {
    format!("-- allow: {}", rule.name())
}

/// Within a single replay Postgres and SQL Server keep object ids over renames and
/// schema moves. Across databases an id means nothing: use the planner's names.
pub(crate) async fn read(db: &mut Db, replay: bool) -> Result<Findings, Error> {
    let enabled = |rule: Rule| RULES.try_with(|(project, _)| !project.iter().any(|name| name == rule.name())).unwrap_or(false);
    if !Rule::ALL.into_iter().any(enabled) {
        return Ok(Findings::new());
    }
    let queries: Vec<(Rule, String)> = match db.dialect() {
        Dialect::Postgres => postgres(),
        Dialect::Mysql => mysql(&catalog::mysql_tool_tables(db).await?),
        Dialect::Sqlite => sqlite(),
        Dialect::Sqlserver => sqlserver(),
    };
    let mut out = Findings::new();
    for (rule, sql) in queries {
        if !enabled(rule) {
            continue;
        }
        for r in db.rows(&sql).await? {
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
            let key = if let Some(id) = r.get("physical").filter(|_| replay) {
                Subject { table: id.to_string(), ..Default::default() }
            } else {
                let columns = match r.get("cols_json") {
                    Some(json) => serde_json::from_str::<Vec<String>>(json).map_err(|e| Error::new(e.to_string()))?.iter().map(|s| name(s)).collect(),
                    None => r.get("col_name").map(name).into_iter().collect(),
                };
                Subject { table: table("ns", r.text("tbl")), columns, parent: r.get("parent_name").map(|p| table("parent_ns", p)), index: r.get("idx").map(name) }
            };
            let entry = out.entry((rule, key)).or_insert_with(|| shown.clone());
            if shown < *entry {
                *entry = shown;
            }
        }
    }
    Ok(out)
}

fn postgres() -> Vec<(Rule, String)> {
    let tables = format!(
        "c.relkind in ('r', 'p') and not c.relispartition and {} and {} and {} and {}",
        catalog::user_ns(), catalog::pg_not_history("c"), catalog::not_extension("pg_class", "c"), catalog::project_relation("c", "n")
    );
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
            format!(
                "select format('%I.%I', n.nspname, c.relname) as tbl, cols.cols_json, format('%I.%I', pn.nspname, p.relname) as parent_name,
                   format('%s:%s:%s:%s', c.oid, k.conkey, p.oid, k.confkey) as physical,
                   format('%s (%s) → %s', c.oid::regclass, cols.names, k.confrelid::regclass) as shown
                 from pg_constraint k join pg_class c on c.oid = k.conrelid join pg_namespace n on n.oid = c.relnamespace
                 join pg_class p on p.oid = k.confrelid join pg_namespace pn on pn.oid = p.relnamespace
                 cross join lateral (select string_agg(quote_ident(a.attname), ', ' order by x.n) as names, json_agg(quote_ident(a.attname) order by x.n)::text as cols_json
                   from unnest(k.conkey) with ordinality x(num, n) join pg_attribute a on a.attrelid = k.conrelid and a.attnum = x.num) cols
                 where k.contype = 'f' and k.conparentid = 0 and {tables}
                   and not exists (select from pg_index i where i.indrelid = k.conrelid and i.indisvalid and i.indpred is null
                     and i.indnkeyatts >= cardinality(k.conkey)
                     and (i.indkey::int2[])[0:cardinality(k.conkey) - 1] @> k.conkey and (i.indkey::int2[])[0:cardinality(k.conkey) - 1] <@ k.conkey)"
            ),
        ),
        (Rule::TimestampWithoutTimeZone, column("'timestamp'::regtype, 'timestamp[]'::regtype")),
        (Rule::JsonNotJsonb, column("'json'::regtype, 'json[]'::regtype")),
        (
            Rule::DuplicateIndex,
            // Of two indexes with the same columns, operator classes, order, expressions, predicate
            // and method, flag a plain one beside a unique one, else the later plain name.
            // Never advise dropping an index enforcing a constraint.
            format!(
                "select format('%I.%I', n.nspname, c.relname) as tbl, x.relname as idx, i.indexrelid::text as physical, format('%s, as %s', i.indexrelid::regclass, j.indexrelid::regclass) as shown
                 from pg_index i join pg_class x on x.oid = i.indexrelid join pg_class c on c.oid = i.indrelid join pg_namespace n on n.oid = c.relnamespace
                 join pg_index j on j.indrelid = i.indrelid and j.indexrelid <> i.indexrelid
                   and j.indnkeyatts = i.indnkeyatts and j.indkey = i.indkey and j.indclass = i.indclass and j.indcollation = i.indcollation
                   and j.indoption::text = i.indoption::text and not i.indisexclusion and not j.indisexclusion and i.indisvalid and j.indisvalid
                   and coalesce(pg_get_expr(j.indexprs, j.indrelid), '') = coalesce(pg_get_expr(i.indexprs, i.indrelid), '')
                   and coalesce(pg_get_expr(j.indpred, j.indrelid), '') = coalesce(pg_get_expr(i.indpred, i.indrelid), '')
                   and coalesce(to_jsonb(j) ->> 'indnullsnotdistinct', '') = coalesce(to_jsonb(i) ->> 'indnullsnotdistinct', '')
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
           group_concat(concat_ws(':', hex(column_name), coalesce(sub_part, ''), coalesce(collation, '')) order by seq_in_index separator ',') as cols
         from information_schema.statistics where table_schema = database() and is_visible = 'YES' and index_type = 'BTREE'
         group by table_name, index_name, non_unique, index_type
         having count(column_name) = count(*) and octet_length(cols) < @@group_concat_max_len";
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
                 where table_schema = database() and extra like '%auto_increment%' and data_type in ('tinyint', 'smallint', 'mediumint', 'int') and {own}"
            ),
        ),
        (
            Rule::DuplicateIndex,
            format!(
                "select i.t as tbl, i.i as idx, concat(i.i, ', as ', j.i) as shown from ({indexes}) i join ({indexes}) j
                   on j.t = i.t and j.i <> i.i and j.cols = i.cols and j.ty = i.ty
                 where {} and i.nu = 1 and (j.nu = 0 or i.i > j.i)",
                catalog::mysql_project("i.t", tools)
            ),
        ),
    ]
}

fn sqlite() -> Vec<(Rule, String)> {
    let tables = format!("select name from pragma_table_list where schema = 'main' and type = 'table' and {}", catalog::sqlite_project("name"));
    // Each index's columns in order, by name; an index over an expression, or partial, isn't read.
    let indexes = format!(
        "select t.name as t, l.name as i, l.\"unique\" as u, l.origin as o, l.partial as p,
           (select group_concat(v, ',') from (select hex(x.name) || ' ' || x.\"desc\" || ' ' || hex(x.coll) as v from pragma_index_xinfo(l.name) x where x.key = 1 order by x.seqno)) as cols,
           (select count(*) from pragma_index_xinfo(l.name) x where x.key = 1 and x.name is null) as exprs
         from ({tables}) t, pragma_index_list(t.name) l"
    );
    vec![
        (Rule::MissingPrimaryKey, format!("select name as tbl, name as shown from ({tables}) t where not exists (select 1 from pragma_table_info(t.name) where pk > 0)")),
        (
            Rule::UnindexedForeignKey,
            // A foreign key's columns, each by its place in it; served by an index that leads with
            // them all, or by the table's rowid where it is that rowid alone.
            format!(
                "with fk as (select t.name as t, f.id as id, f.\"from\" as col, f.\"table\" as parent from ({tables}) t, pragma_foreign_key_list(t.name) f order by t.name, f.id, f.seq),
                 keys as (select t, id, parent, count(*) as n, group_concat(col, ', ') as cols, json_group_array(col) as names from fk group by t, id, parent)
                 select keys.t as tbl, keys.names as cols_json, keys.parent as parent_name, keys.t || ' (' || keys.cols || ') → ' || keys.parent as shown from keys
                 where not exists (select 1 from pragma_index_list(keys.t) l where l.partial = 0
                     and (select count(distinct c.name collate nocase) from pragma_index_info(l.name) c where c.seqno < keys.n and c.name collate nocase in (select col from fk where fk.t = keys.t and fk.id = keys.id)) = keys.n)
                   and not (keys.n = 1 and exists (select 1 from pragma_table_info(keys.t) p where p.pk = 1 and lower(p.type) = 'integer' and p.name = keys.cols
                     and (select count(*) from pragma_table_info(keys.t) where pk > 0) = 1))"
            ),
        ),
        (
            Rule::DuplicateIndex,
            format!(
                "with ix as ({indexes})
                 select i.t as tbl, i.i as idx, i.i || ', as ' || j.i as shown from ix i join ix j on j.t = i.t and j.i <> i.i and j.cols = i.cols
                 where i.p = 0 and j.p = 0 and i.exprs = 0 and j.exprs = 0
                   and i.u = 0 and (j.u = 1 or i.i > j.i)"
            ),
        ),
    ]
}

fn sqlserver() -> Vec<(Rule, String)> {
    let own = format!("t.is_ms_shipped = 0 and {}", catalog::not_history("t.name"));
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
                "select schema_name() as own_schema, s.name as ns, t.name as tbl, '[' + cols.names + ']' as cols_json,
                   concat(t.object_id, ':', cols.pairs, ':', k.referenced_object_id) as physical,
                   object_schema_name(k.referenced_object_id) as parent_ns, object_name(k.referenced_object_id) as parent_name,
                   t.name + ' (' + cols.shown + N') → ' + object_name(k.referenced_object_id) as shown
                 from sys.foreign_keys k join sys.tables t on t.object_id = k.parent_object_id join sys.schemas s on s.schema_id = t.schema_id
                 cross apply (select string_agg(N'\"' + string_escape(c.name, 'json') + N'\"', ',') within group (order by fc.constraint_column_id) as names,
                     string_agg(concat(fc.parent_column_id, '.', fc.referenced_column_id), ',') within group (order by fc.constraint_column_id) as pairs,
                     string_agg(cast(c.name as nvarchar(max)), ', ') within group (order by fc.constraint_column_id) as shown
                   from sys.foreign_key_columns fc join sys.columns c on c.object_id = fc.parent_object_id and c.column_id = fc.parent_column_id where fc.constraint_object_id = k.object_id) cols
                 where {own} and k.is_disabled = 0 and not exists (select 1 from sys.indexes i where i.object_id = k.parent_object_id and i.has_filter = 0 and i.is_disabled = 0 and i.is_hypothetical = 0 and i.type in (1, 2)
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
                 select schema_name() as own_schema, s.name as ns, t.name as tbl, i.i as idx, concat(i.o, '.', i.id) as physical, i.i + ', as ' + j.i as shown
                 from ix i join ix j on j.o = i.o and j.id <> i.id and j.cols = i.cols and coalesce(j.inc, '') = coalesce(i.inc, '') and j.f = i.f and j.ty = i.ty
                 join sys.tables t on t.object_id = i.o join sys.schemas s on s.schema_id = t.schema_id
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
        let f = |rule, key: &str| ((rule, Subject { table: key.to_string(), ..Default::default() }), key.to_string());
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
        assert_eq!(allowed_in(sql), vec![Rule::MissingPrimaryKey, Rule::JsonNotJsonb]);
        assert!(allowed_in("select $$\n-- allow: missing-primary-key\n$$;").is_empty());
        assert!(allowed_in("/*\n-- allow: missing-primary-key\n*/").is_empty());
        for rule in Rule::ALL {
            assert_eq!(allowed_in(&allow_line(rule)), vec![rule]);
            assert_eq!(Rule::named(rule.name()), Some(rule));
        }
    }
}
