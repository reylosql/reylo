//! The locks a Postgres migration holds on tables that already have rows. A statement that checks
//! every row, builds an index or copies a table while it holds a lock that blocks writes stops the
//! app's writes to that table for as long as it runs, which on a large table is an outage. Most such
//! changes have a shape that doesn't: a constraint added `not valid` and validated in a later
//! transaction (validation blocks no writes), a `not null` proven by a validated check first, an
//! index built `concurrently` in a file of its own. An index the plan replaces is dropped only once
//! its replacement is built, in one transaction with what takes the new one in its place, so that
//! the table is never without it; a unique one that must go first is built again in the drop's own
//! transaction, which blocks writes. `lock_safe` writes a plan in those shapes, as several files;
//! `run_watched` runs a file on a shadow and says which of its statements still hold such a lock,
//! reading the parse tree for the scans and the tables' storage for the rewrites, so that whether a
//! statement copies a table is Postgres's own answer, not a list of rules.

use crate::commands::{run, Migration};
use crate::db::Db;
use crate::diff::postgres::quote_ident;
use crate::diff::Plan;
use crate::{Dialect, Error};
use syntax::postgres::protobuf::{node::Node as N, AlterTableType as At, ConstrType, ObjectType, RangeVar};
use std::collections::{BTreeMap, BTreeSet};

/// What a plan finds in the database it changes, for `lock_safe`.
#[derive(Clone, Debug, Default)]
pub struct Existing {
    /// Each plain table and materialized view (not a partitioned table, where neither `not valid`
    /// foreign keys nor concurrent index builds are taken on every supported version), under the
    /// name a statement on the search path writes it with and under its qualified name, to its
    /// qualified name.
    pub tables: BTreeMap<String, String>,
    /// Each index of those and of partitioned tables, under both names.
    pub indexes: BTreeMap<String, Index>,
    /// The name of every relation, as the server stores it: a temporary name is one none holds.
    pub names: BTreeSet<String>,
    /// Every table, partitioned ones too, under both names, to its qualified name.
    pub relations: BTreeMap<String, String>,
    /// Each foreign key, by its table's qualified name and its own.
    pub foreign_keys: BTreeMap<(String, String), ForeignKey>,
    /// Qualified names of tables that have `force row level security` (or an inheriting child that
    /// does): a pre-check `select` as a non-`bypassrls` owner would silently skip hidden rows.
    pub force_rls: BTreeSet<String>,
    /// Unqualified stored names of user/extension functions marked `volatile` (`provolatile = 'v'`):
    /// a `check` calling one is skipped so the pre-check never executes side effects twice.
    pub volatile_functions: BTreeSet<String>,
    /// Qualified names of tables in an inheritance tree, a parent's or a partition's: a not null one
    /// of them gets reaches the others, where a key or an identity refuses it while `not valid`.
    pub inherited: BTreeSet<String>,
}

/// A foreign key of a table that has rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKey {
    /// The qualified name of the table it references.
    pub referenced: String,
    /// Its columns, and the ones it references, as the server stores their names.
    pub columns: Vec<String>,
    pub referenced_columns: Vec<String>,
}

/// An index of a table that has rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    /// Its table's qualified name.
    pub table: String,
    /// Its name, as the server stores it.
    pub name: String,
    /// The kind of constraint it is the index of: `p`, `u` or `x`, or a space for none.
    pub key: char,
    /// Whether it refuses a second row of the same key: a primary key's, a unique constraint's or
    /// a unique index.
    pub unique: bool,
}

/// What waits for a table's last build, each a statement of the plan.
#[derive(Default)]
struct Waits {
    /// The foreign keys on a key it drops.
    keys: Vec<usize>,
    /// The drops of its indexes and keys.
    drops: Vec<usize>,
    /// What names an index whose finish waits.
    named: Vec<usize>,
    /// The foreign keys added back.
    back: Vec<usize>,
}

impl Existing {
    /// The tables named, each under that name alone, with no index.
    pub fn of(tables: &[&str]) -> Existing {
        let tables: BTreeMap<String, String> = tables.iter().map(|t| (t.to_string(), t.to_string())).collect();
        Existing { names: tables.keys().map(|t| crate::sql::last_written(t)).collect(), relations: tables.clone(), tables, ..Existing::default() }
    }

    /// With a foreign key named `name` from `table`'s `columns` to `referenced`'s `to`.
    pub fn with_foreign_key(mut self, table: &str, name: &str, columns: &[&str], referenced: &str, to: &[&str]) -> Existing {
        let names = |c: &[&str]| c.iter().map(|c| c.to_string()).collect();
        self.foreign_keys.insert((table.to_string(), name.to_string()), ForeignKey { referenced: referenced.to_string(), columns: names(columns), referenced_columns: names(to) });
        self
    }

    /// With an index named `index` (as a statement names it) on `table`, of a constraint of the
    /// kind `key` (`p`, `u` or `x`) or a space for none.
    pub fn with_index(mut self, index: &str, table: &str, key: char) -> Existing {
        let name = crate::sql::last_written(index);
        self.indexes.insert(index.to_string(), Index { table: table.to_string(), name: name.clone(), key, unique: matches!(key, 'p' | 'u') });
        self.names.insert(name);
        self
    }

    /// With a unique index named `index` on `table`, of no constraint.
    pub fn with_unique_index(mut self, index: &str, table: &str) -> Existing {
        self = self.with_index(index, table, ' ');
        if let Some(i) = self.indexes.get_mut(index) {
            i.unique = true;
        }
        self
    }
}

/// The tables and materialized views of `db`, their indexes, and every relation's name.
pub async fn existing(db: &mut Db) -> Result<Existing, Error> {
    const OWN: &str = r"n.nspname not in ('pg_catalog', 'information_schema') and n.nspname not like 'pg\_%'";
    let tables = db
        .rows(&format!(
            "select c.oid::regclass::text as shown, format('%I.%I', n.nspname, c.relname) as qualified
            from pg_class c join pg_namespace n on n.oid = c.relnamespace
            where c.relkind in ('r', 'm') and {OWN}"
        ))
        .await?;
    let indexes = db
        .rows(&format!(
            "select i.indexrelid::regclass::text as shown, format('%I.%I', n.nspname, c.relname) as qualified, c.relname as stored, format('%I.%I', tn.nspname, t.relname) as table_name, i.indisunique as is_unique,
              coalesce((select co.contype::text from pg_constraint co where co.conindid = i.indexrelid and co.conrelid = i.indrelid and co.contype in ('p', 'u', 'x')), ' ') as key
            from pg_index i join pg_class c on c.oid = i.indexrelid join pg_namespace n on n.oid = c.relnamespace
              join pg_class t on t.oid = i.indrelid join pg_namespace tn on tn.oid = t.relnamespace
            where t.relkind in ('r', 'm', 'p') and {OWN}"
        ))
        .await?;
    let names = db.rows(&format!("select c.relname as stored, c.oid::regclass::text as shown, format('%I.%I', n.nspname, c.relname) as qualified, c.relkind in ('r', 'm', 'p') as table from pg_class c join pg_namespace n on n.oid = c.relnamespace where {OWN}")).await?;
    let foreign_keys = db
        .rows(&format!(
            "select format('%I.%I', n.nspname, c.relname) as table_name, co.conname as name, format('%I.%I', rn.nspname, r.relname) as referenced,
              (select string_agg(a.attname, chr(31) order by k.n) from unnest(co.conkey) with ordinality k(num, n) join pg_attribute a on a.attrelid = co.conrelid and a.attnum = k.num) as columns,
              (select string_agg(a.attname, chr(31) order by k.n) from unnest(co.confkey) with ordinality k(num, n) join pg_attribute a on a.attrelid = co.confrelid and a.attnum = k.num) as referenced_columns
            from pg_constraint co join pg_class c on c.oid = co.conrelid join pg_namespace n on n.oid = c.relnamespace
              join pg_class r on r.oid = co.confrelid join pg_namespace rn on rn.oid = r.relnamespace
            where co.contype = 'f' and co.conparentid = 0 and {OWN}"
        ))
        .await?;
    let force_rls = db
        .rows(&format!(
            "with recursive tree(root, rel) as (
               select c.oid, c.oid from pg_class c join pg_namespace n on n.oid = c.relnamespace
               where c.relkind in ('r', 'm') and {OWN}
               union all
               select t.root, i.inhrelid from tree t join pg_inherits i on i.inhparent = t.rel
             )
             select distinct format('%I.%I', n.nspname, c.relname) as qualified
             from tree t join pg_class c on c.oid = t.root join pg_namespace n on n.oid = c.relnamespace
               join pg_class r on r.oid = t.rel
             where r.relrowsecurity and r.relforcerowsecurity"
        ))
        .await?;
    let volatile_functions = db
        .rows("select distinct p.proname as name from pg_proc p join pg_namespace n on n.oid = p.pronamespace where p.provolatile = 'v' and n.nspname not in ('pg_catalog', 'information_schema')")
        .await?;
    let inherited = db.rows(&format!("select distinct format('%I.%I', n.nspname, c.relname) as qualified from (select inhrelid as r from pg_inherits union select inhparent from pg_inherits) i join pg_class c on c.oid = i.r join pg_namespace n on n.oid = c.relnamespace where {OWN}")).await?;
    let mut out = Existing {
        names: names.iter().map(|r| r.text("stored").to_string()).collect(),
        force_rls: force_rls.iter().map(|r| r.text("qualified").to_string()).collect(),
        volatile_functions: volatile_functions.iter().map(|r| r.text("name").to_string()).collect(),
        inherited: inherited.iter().map(|r| r.text("qualified").to_string()).collect(),
        ..Existing::default()
    };
    for r in names.iter().filter(|r| r.flag("table")) {
        for name in [r.text("shown"), r.text("qualified")] {
            out.relations.insert(name.to_string(), r.text("qualified").to_string());
        }
    }
    let split = |list: &str| list.split('\u{1f}').filter(|c| !c.is_empty()).map(String::from).collect();
    out.foreign_keys = foreign_keys
        .iter()
        .map(|r| ((r.text("table_name").to_string(), r.text("name").to_string()), ForeignKey { referenced: r.text("referenced").to_string(), columns: split(r.text("columns")), referenced_columns: split(r.text("referenced_columns")) }))
        .collect();
    for r in &tables {
        for name in [r.text("shown"), r.text("qualified")] {
            out.tables.insert(name.to_string(), r.text("qualified").to_string());
        }
    }
    for r in &indexes {
        for name in [r.text("shown"), r.text("qualified")] {
            out.indexes.insert(name.to_string(), Index { table: r.text("table_name").to_string(), name: r.text("stored").to_string(), key: r.text("key").chars().next().unwrap_or(' '), unique: r.flag("is_unique") });
        }
    }
    Ok(out)
}

/// A relation as a statement names it: `users`, `billing.invoices`, each part quoted as needed.
fn named(r: &RangeVar) -> String {
    if r.schemaname.is_empty() {
        quote_ident(&r.relname)
    } else {
        format!("{}.{}", quote_ident(&r.schemaname), quote_ident(&r.relname))
    }
}

/// A name a list of parts makes (`drop index billing.invoices_due`), each quoted as needed.
fn named_parts(parts: &[syntax::postgres::protobuf::Node]) -> Option<String> {
    let parts: Option<Vec<String>> = parts
        .iter()
        .map(|p| match &p.node {
            Some(N::String(s)) => Some(quote_ident(&s.sval)),
            _ => None,
        })
        .collect();
    parts.filter(|p| !p.is_empty()).map(|p| p.join("."))
}

/// The one statement `sql` holds, parsed.
fn parsed(sql: &str) -> Option<N> {
    let result = syntax::postgres::parse(sql, 0).ok()?;
    let [raw] = result.protobuf.stmts.as_slice() else { return None };
    raw.stmt.as_ref()?.node.clone()
}

/// The columns of a constraint's key, where each is a plain column.
fn key_columns(keys: &[syntax::postgres::protobuf::Node]) -> Option<Vec<String>> {
    keys.iter()
        .map(|k| match &k.node {
            Some(N::String(s)) => Some(quote_ident(&s.sval)),
            _ => None,
        })
        .collect()
}

/// A key's storage parameters as an index takes them, ` with (fillfactor = 70)`, or nothing for
/// none; `None` for a value written in a form this doesn't read.
fn storage_parameters(options: &[syntax::postgres::protobuf::Node]) -> Option<String> {
    let mut out = Vec::new();
    for option in options {
        let Some(N::DefElem(d)) = &option.node else { return None };
        if !d.defnamespace.is_empty() {
            return None;
        }
        let value = match d.arg.as_ref().and_then(|a| a.node.as_ref()) {
            None => None,
            Some(N::Integer(i)) => Some(i.ival.to_string()),
            Some(N::Float(f)) => Some(f.fval.clone()),
            Some(N::Boolean(b)) => Some(b.boolval.to_string()),
            Some(N::String(s)) => Some(sql_string(&s.sval)),
            Some(N::TypeName(n)) => match n.names.as_slice() {
                [name] => match &name.node {
                    Some(N::String(s)) if n.typmods.is_empty() && n.array_bounds.is_empty() => Some(quote_ident(&s.sval)),
                    _ => return None,
                },
                _ => return None,
            },
            Some(_) => return None,
        };
        out.push(match value {
            Some(value) => format!("{} = {value}", quote_ident(&d.defname)),
            None => quote_ident(&d.defname),
        });
    }
    Some(if out.is_empty() { String::new() } else { format!(" with ({})", out.join(", ")) })
}

/// The name of the check that proves a column holds no null before `set not null` reads it: the
/// column's, cut where a name would pass Postgres's 63 bytes.
fn not_null_check(column: &str) -> String {
    const SUFFIX: &str = "_not_null";
    format!("{}{SUFFIX}", cut(column, 63 - SUFFIX.len()))
}

/// `name` cut to at most `bytes` bytes, on a character's boundary.
fn cut(name: &str, bytes: usize) -> &str {
    let mut end = name.len().min(bytes);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// Whether a boolean option is on: written bare (`concurrently`), or with a value Postgres reads as
/// true (`true`, `on`, `1`, `yes`), never `false`, `off` or `0`.
fn option_on(d: &syntax::postgres::protobuf::DefElem) -> bool {
    match d.arg.as_ref().and_then(|a| a.node.as_ref()) {
        None => true,
        Some(N::Boolean(b)) => b.boolval,
        Some(N::Integer(i)) => i.ival != 0,
        Some(N::String(s)) => matches!(s.sval.to_ascii_lowercase().as_str(), "true" | "on" | "yes" | "1" | "t" | "y"),
        _ => false,
    }
}

/// Whether a parse tree's enum field holds `value`.
fn is<T: Into<i32>>(field: i32, value: T) -> bool {
    field == value.into()
}

/// The columns, as (table as the statement names it, column), that a statement of `plan` needs not
/// null when it runs, each with the first statement that does: one given an identity, and the key
/// of a primary key added to a table. Their `set not null` can't wait for the last file.
fn needs_not_null(trees: &[Option<N>]) -> BTreeMap<(String, String), usize> {
    let mut found: Vec<((String, String), usize)> = Vec::new();
    for (k, tree) in trees.iter().enumerate() {
        let mut out = BTreeSet::new();
        let Some(N::AlterTableStmt(a)) = tree else { continue };
        let Some(rel) = a.relation.as_ref().map(named) else { continue };
        for cmd in &a.cmds {
            let Some(N::AlterTableCmd(cmd)) = &cmd.node else { continue };
            if is(cmd.subtype, At::AtAddIdentity) {
                out.insert((rel.clone(), cmd.name.clone()));
            } else if is(cmd.subtype, At::AtReplicaIdentity) {
                // Only an index's identity needs its columns not null, which the statement doesn't name.
                if matches!(cmd.def.as_ref().and_then(|d| d.node.as_ref()), Some(N::ReplicaIdentityStmt(r)) if r.identity_type == "i") {
                    out.insert((rel.clone(), "*".to_string()));
                }
            } else if is(cmd.subtype, At::AtAddInherit) {
                // A table that takes a parent must have its not nulls already: every column of it.
                out.insert((rel.clone(), "*".to_string()));
            } else if is(cmd.subtype, At::AtAttachPartition) {
                if let Some(N::PartitionCmd(p)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) {
                    if let Some(part) = p.name.as_ref() {
                        out.insert((named(part), "*".to_string()));
                    }
                }
            } else if is(cmd.subtype, At::AtAddConstraint) {
                if let Some(N::Constraint(c)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) {
                    if is(c.contype, ConstrType::ConstrPrimary) {
                        out.extend(c.keys.iter().filter_map(|k| match &k.node {
                            Some(N::String(s)) => Some((rel.clone(), s.sval.clone())),
                            _ => None,
                        }));
                    }
                }
            }
        }
        found.extend(out.into_iter().map(|column| (column, k)));
    }
    let mut first = BTreeMap::new();
    for (column, k) in found {
        first.entry(column).or_insert(k);
    }
    first
}

/// What one statement of a plan becomes in the lock-safe shape. A table's columns a later statement
/// needs not null are `(table, column)`, or `(table, "*")` for every column of a table that joins a
/// parent, which must have its not nulls as it joins.
enum Shape {
    /// Kept as it is, in the file being written.
    Kept,
    /// In the file being written; then, in the last file, a validation (a scan that blocks no
    /// writes) and what finishes the change once every validation has run (`set not null`, which
    /// holds a lock that blocks reads and writes until the file commits); plus an optional
    /// non-blocking `do` pre-check to place at the top of the file before any DDL when
    /// `strict_checks` is on. Where a primary key built later needs the change finished, its
    /// validation and finish open the file that adds the key instead: the key's index.
    Later(String, String, Vec<String>, Option<Precheck>, Option<usize>),
    /// An index built concurrently in a file of its own, then what takes it as the plan's in the
    /// file after.
    Built(Build),
}

/// A lock-free `do` pre-check for a split Postgres `check` or `set not null` constraint, placed at
/// the top of the file that adds it `not valid` so existing violating rows roll back the file
/// before any constraint is dropped or added.
struct Precheck {
    /// The table's qualified name (from `existing.tables`, e.g. `public.users`).
    table: String,
    /// The table target in `from` (`users`, `only users`, `billing.invoices`).
    from: String,
    /// The table as written (without `only `), for the error message.
    rel: String,
    /// Candidate column identifiers referenced by the check (stored/lowercased names).
    columns: BTreeSet<String>,
    kind: PrecheckKind,
}

enum PrecheckKind {
    Check { constraint: String, expr: String },
    NotNull { column: String },
}

impl Precheck {
    fn sql(&self) -> String {
        let mut using = Vec::new();
        let (schema, table_name) = match split_qualified(&self.table) {
            Some((s, t)) => (Some(s), t),
            None => (None, stored(&self.table)),
        };
        let (condition, message) = match &self.kind {
            PrecheckKind::Check { constraint, expr } => {
                using.push("errcode = 'check_violation'".to_string());
                if let Some(s) = &schema {
                    using.push(format!("schema = {}", sql_string(s)));
                }
                using.push(format!("table = {}", sql_string(&table_name)));
                using.push(format!("constraint = {}", sql_string(constraint)));
                let close_nl = if crate::sql::has_trailing_line_comment(expr) { "\n" } else { "" };
                (format!("not ({expr}{close_nl})"), format!("existing rows in {} violate check constraint \"{}\"", self.rel, constraint))
            }
            PrecheckKind::NotNull { column } => {
                using.push("errcode = 'not_null_violation'".to_string());
                if let Some(s) = &schema {
                    using.push(format!("schema = {}", sql_string(s)));
                }
                using.push(format!("table = {}", sql_string(&table_name)));
                using.push(format!("column = {}", sql_string(column)));
                (format!("{} is not distinct from null", quote_ident(column)), format!("existing rows in {} have null values in column \"{}\"", self.rel, column))
            }
        };
        // PL/pgSQL declares an implicit `FOUND` variable in every `do` block; when the check
        // references a column named `found`, resolve ambiguous names to the table column.
        let conflict = if self.columns.contains("found") { "\n#variable_conflict use_column" } else { "" };
        let body = format!(
            "{conflict}\nbegin\n  if exists (select 1 from {} where {condition}) then\n    raise exception {}\n      using {};\n  end if;\nend ",
            self.from,
            raise_message(&message),
            using.join(", ")
        );
        let tag = dollar_tag(&body);
        format!("do {tag}{body}{tag}")
    }
}

/// Stored names of functions called (`<ident>(`) in `expr`.
fn expr_called_functions(expr: &str) -> BTreeSet<String> {
    use crate::sql::{tokenize, TokenKind};
    let t = tokenize(expr, Dialect::Postgres);
    (0..t.len())
        .filter(|&k| matches!(t[k].kind, TokenKind::Word | TokenKind::Quoted) && t.get(k + 1).is_some_and(|n| n.kind == TokenKind::Symbol && n.text == "("))
        .map(|k| stored(&t[k].text))
        .collect()
}

/// A dollar-quote tag absent from `body`: `$$`, else `$reylo$`, `$reylo_1$`, ….
fn dollar_tag(body: &str) -> String {
    if !body.contains("$$") {
        return "$$".to_string();
    }
    if !body.contains("$reylo$") {
        return "$reylo$".to_string();
    }
    for n in 1.. {
        let tag = format!("$reylo_{n}$");
        if !body.contains(&tag) {
            return tag;
        }
    }
    unreachable!()
}

fn sql_string(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// A PL/pgSQL `raise exception` literal: `%` is doubled so an identifier holding `%` is never read
/// as a format placeholder.
fn raise_message(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''").replace('%', "%%"))
}

/// The expression inside `check (<expr>)` of an `alter table … add constraint … check (…)`, as
/// written, with redundant outer wrapping parentheses stripped.
fn extract_check_expr(statement: &str) -> Option<String> {
    use crate::sql::{tokenize, TokenKind};
    let t = tokenize(statement, Dialect::Postgres);
    let mut depth = 0i32;
    let mut seen_add = false;
    let mut open = None;
    for k in 0..t.len() {
        if t[k].kind == TokenKind::Symbol {
            match t[k].text.as_str() {
                "(" => depth += 1,
                ")" => depth -= 1,
                _ => {}
            }
        } else if depth == 0 && t[k].kind == TokenKind::Word {
            let up = t[k].upper();
            if up == "ADD" {
                seen_add = true;
            } else if seen_add && up == "CHECK" && t.get(k + 1).is_some_and(|n| n.kind == TokenKind::Symbol && n.text == "(") {
                open = Some(k + 1);
                break;
            }
        }
    }
    let open = open?;
    let mut d = 0i32;
    let mut close = None;
    for k in open..t.len() {
        if t[k].kind == TokenKind::Symbol {
            match t[k].text.as_str() {
                "(" => d += 1,
                ")" => {
                    d -= 1;
                    if d == 0 {
                        close = Some(k);
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    let close = close?;
    let mut inner = statement[t[open].end..t[close].start].trim();
    while inner.starts_with('(') && inner.ends_with(')') {
        let inner_tokens = tokenize(inner, Dialect::Postgres);
        if inner_tokens.len() < 2 {
            break;
        }
        let mut d = 0i32;
        let mut wraps_all = true;
        for (i, tok) in inner_tokens.iter().enumerate() {
            if tok.kind == TokenKind::Symbol {
                match tok.text.as_str() {
                    "(" => d += 1,
                    ")" => {
                        d -= 1;
                        if d == 0 && i + 1 < inner_tokens.len() {
                            wraps_all = false;
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        if wraps_all && d == 0 {
            inner = inner[1..inner.len() - 1].trim();
        } else {
            break;
        }
    }
    (!inner.is_empty()).then(|| inner.to_string())
}

/// Every word or quoted identifier in `expr`, in its stored Postgres form: a sound superset of the
/// column names `expr` reads.
fn expr_identifiers(expr: &str) -> BTreeSet<String> {
    use crate::sql::{tokenize, TokenKind};
    tokenize(expr, Dialect::Postgres)
        .into_iter()
        .filter(|t| matches!(t.kind, TokenKind::Word | TokenKind::Quoted))
        .map(|t| stored(&t.text))
        .collect()
}

/// An index the plan builds on a table that has rows.
struct Build {
    /// The table, by its qualified name.
    table: String,
    /// The index's name, as the server stores it: the constraint's, for a key.
    name: String,
    what: Built,
}

enum Built {
    /// `create index`, as the plan writes it, and the schema its table is named in (`billing.`).
    Index { statement: String, schema: String },
    /// A unique constraint or a primary key: its index, then the constraint added over it.
    Key { rel: String, primary: bool, columns: Vec<String>, including: Vec<String>, nulls_not_distinct: bool, with: String, tablespace: String },
}

/// `create [unique] index [if not exists] <name> on`, its name apart. Spacing is ASCII's, as
/// Postgres reads it: a U+3000 or a U+00A0 is part of a name there.
static NAMED: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    let pattern = r#"(?is)^(\s*create\s+(?:unique\s+)?index)((?:\s|/\*.*?\*/)+(?:if\s+not\s+exists(?:\s|/\*.*?\*/)+)?)("(?:[^"]|"")+"|[^ \t\n\r\x0B\x0C"(/]+)((?:\s|/\*.*?\*/)+on\s)"#;
    regex::Regex::new(&pattern.replace("\\s", r"[ \t\n\r\x0B\x0C]")).expect("a valid pattern")
});

/// A name as the server stores it: unquoted, its ASCII letters folded to lower case.
fn stored(name: &str) -> String {
    match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(inner) => inner.replace("\"\"", "\""),
        None => name.to_ascii_lowercase(),
    }
}

impl Build {
    /// Whether it is a primary key's.
    fn primary(&self) -> bool {
        matches!(self.what, Built::Key { primary: true, .. })
    }

    /// Whether it can be built under another name than its own.
    fn renamable(&self) -> bool {
        match &self.what {
            Built::Index { statement, .. } => NAMED.captures(statement).is_some_and(|c| stored(&c[3]) == self.name),
            Built::Key { .. } => true,
        }
    }

    /// The statement that builds it concurrently, under the name `under`.
    fn create(&self, under: &str) -> String {
        match &self.what {
            Built::Index { statement, .. } => {
                let statement = statement.trim_end();
                match NAMED.captures(statement).filter(|_| under != self.name) {
                    Some(c) => format!("{} concurrently{}{}{}{}", &c[1], &c[2], quote_ident(under), &c[4], &statement[c.get(0).map_or(0, |m| m.end())..]),
                    // Under its own name, the statement as the plan writes it.
                    None => {
                        static CREATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)^(\s*create\s+(?:unique\s+)?index)\b").expect("a valid pattern"));
                        CREATE.replace(statement, "$1 concurrently").into_owned()
                    }
                }
            }
            Built::Key { rel, columns, including, nulls_not_distinct, with, tablespace, .. } => {
                let include = if including.is_empty() { String::new() } else { format!(" include ({})", including.join(", ")) };
                format!("create unique index concurrently {} on {rel} ({}){include}{}{with}{tablespace}", quote_ident(under), columns.join(", "), if *nulls_not_distinct { " nulls not distinct" } else { "" })
            }
        }
    }

    /// What takes the index built under `under` as the plan's: the constraint added over it, which
    /// takes the constraint's name, or the index renamed to its own.
    fn finish(&self, under: &str) -> Vec<String> {
        match &self.what {
            Built::Index { schema, .. } if under != self.name => vec![format!("alter index {schema}{} rename to {}", quote_ident(under), quote_ident(&self.name))],
            Built::Index { .. } => vec![],
            Built::Key { rel, primary, .. } => {
                vec![format!("alter table {rel} add constraint {} {} using index {}", quote_ident(&self.name), if *primary { "primary key" } else { "unique" }, quote_ident(under))]
            }
        }
    }
}

/// `statement` (whose parse tree is `tree`) in the shape that holds no lock that blocks writes to a
/// table in `tables` while it reads every row.
fn shape(k: usize, statement: &str, tree: Option<&N>, tables: &BTreeMap<String, String>, needs_not_null: &BTreeMap<(String, String), usize>, inherited: &BTreeSet<String>) -> Shape {
    let kept = || Shape::Kept;
    let Some(node) = tree else { return kept() };
    match node {
        N::AlterTableStmt(a) => {
            let Some(rel) = a.relation.as_ref().map(named) else { return kept() };
            let Some(table) = tables.get(&rel) else { return kept() };
            let [cmd] = a.cmds.as_slice() else { return kept() };
            let Some(N::AlterTableCmd(cmd)) = &cmd.node else { return kept() };
            if is(cmd.subtype, At::AtAddConstraint) {
                let Some(N::Constraint(c)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) else { return kept() };
                if c.conname.is_empty() || c.skip_validation {
                    return kept();
                }
                // A not null of its own name (Postgres 18) is added `not valid` and validated later,
                // as a check is; but where a statement needs the column not null, as `set not null`
                // below.
                if is(c.contype, ConstrType::ConstrNotnull) {
                    if inherited.contains(table) {
                        return kept();
                    }
                    let [key] = c.keys.as_slice() else { return kept() };
                    let Some(N::String(column)) = &key.node else { return kept() };
                    let column = column.sval.clone();
                    let needed = [column.clone(), "*".to_string()].into_iter().filter_map(|c| needs_not_null.get(&(rel.clone(), c)).copied()).min();
                    if needed.is_some_and(|j| j <= k) {
                        return kept();
                    }
                    let only = c.is_no_inherit || !a.relation.as_ref().is_some_and(|r| r.inh);
                    let from = if only { format!("only {rel}") } else { rel.clone() };
                    let precheck = Some(Precheck { table: table.clone(), from, rel: rel.clone(), columns: BTreeSet::from([column.clone()]), kind: PrecheckKind::NotNull { column } });
                    return Shape::Later(format!("{} not valid", statement.trim_end()), format!("alter table {rel} validate constraint {}", quote_ident(&c.conname)), vec![], precheck, needed);
                }
                // Added without reading a row, then validated later, which blocks no writes.
                if is(c.contype, ConstrType::ConstrCheck) || is(c.contype, ConstrType::ConstrForeign) {
                    let precheck = if is(c.contype, ConstrType::ConstrCheck) {
                        extract_check_expr(statement).and_then(|expr| {
                            let columns = expr_identifiers(&expr);
                            // A check that calls sequence functions (`nextval`/`setval`/`currval`/`lastval`)
                            // has session/sequence side effects, so running a pre-check before
                            // `validate constraint` would advance it twice or fail in a fresh session.
                            if ["nextval", "setval", "currval", "lastval"].iter().any(|f| columns.contains(*f)) {
                                return None;
                            }
                            let only = c.is_no_inherit || !a.relation.as_ref().is_some_and(|r| r.inh);
                            let from = if only { format!("only {rel}") } else { rel.clone() };
                            Some(Precheck { table: table.clone(), from, rel: rel.clone(), columns, kind: PrecheckKind::Check { constraint: c.conname.clone(), expr } })
                        })
                    } else {
                        None
                    };
                    return Shape::Later(format!("{} not valid", statement.trim_end()), format!("alter table {rel} validate constraint {}", quote_ident(&c.conname)), vec![], precheck, None);
                }
                // Its index built concurrently, with the key's storage parameters and tablespace,
                // then taken as the constraint's. Not a deferrable key's, whose index would check
                // each row at once until the key takes it, refusing writes its deferral lets through.
                let plain = c.indexname.is_empty() && c.access_method.is_empty() && !c.without_overlaps && c.where_clause.is_none() && !c.deferrable && !c.initdeferred;
                let primary = is(c.contype, ConstrType::ConstrPrimary);
                if (is(c.contype, ConstrType::ConstrUnique) || primary) && plain {
                    let (Some(columns), Some(including), Some(with)) = (key_columns(&c.keys), key_columns(&c.including), storage_parameters(&c.options)) else { return kept() };
                    let tablespace = if c.indexspace.is_empty() { String::new() } else { format!(" tablespace {}", quote_ident(&c.indexspace)) };
                    return Shape::Built(Build { table: table.clone(), name: c.conname.clone(), what: Built::Key { rel, primary, columns, including, nulls_not_distinct: c.nulls_not_distinct, with, tablespace } });
                }
                return kept();
            }
            // A validated check that the column is not null lets `set not null` skip its scan. A
            // statement that needs the column not null (a primary key, an identity, a parent, a
            // partition's) keeps it where it is, and the lint says what it holds; but for a primary
            // key built after it, which has it proven and set in the file that adds the key.
            let needed = [cmd.name.clone(), "*".to_string()].into_iter().filter_map(|c| needs_not_null.get(&(rel.clone(), c)).copied()).min();
            if is(cmd.subtype, At::AtSetNotNull) && !cmd.name.is_empty() && needed.is_none_or(|j| j > k) {
                let column = quote_ident(&cmd.name);
                let check = quote_ident(&not_null_check(&cmd.name));
                let only = !a.relation.as_ref().is_some_and(|r| r.inh);
                let from = if only { format!("only {rel}") } else { rel.clone() };
                let precheck = Some(Precheck { table: table.clone(), from, rel: rel.clone(), columns: BTreeSet::from([cmd.name.clone()]), kind: PrecheckKind::NotNull { column: cmd.name.clone() } });
                return Shape::Later(
                    // A null datum, as `set not null` reads it: a composite with a null field is
                    // `is not null` false, but holds no null.
                    format!("alter table {rel} add constraint {check} check ({column} is distinct from null) not valid"),
                    format!("alter table {rel} validate constraint {check}"),
                    vec![statement.trim_end().to_string(), format!("alter table {rel} drop constraint {check}")],
                    precheck,
                    needed,
                );
            }
            kept()
        }
        N::IndexStmt(i) if !i.concurrent => {
            let Some(relation) = i.relation.as_ref() else { return kept() };
            let Some(table) = tables.get(&named(relation)) else { return kept() };
            static CREATE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)^\s*create\s+(?:unique\s+)?index\b").expect("a valid pattern"));
            if !CREATE.is_match(statement) {
                return kept();
            }
            let schema = if relation.schemaname.is_empty() { String::new() } else { format!("{}.", quote_ident(&relation.schemaname)) };
            Shape::Built(Build { table: table.clone(), name: i.idxname.clone(), what: Built::Index { statement: statement.to_string(), schema } })
        }
        _ => kept(),
    }
}

/// The table, as the statement names it, on which a statement makes a unique index, a unique
/// constraint or a primary key.
fn unique_made(tree: Option<&N>) -> Option<String> {
    match tree? {
        N::IndexStmt(i) if i.unique => i.relation.as_ref().map(named),
        N::AlterTableStmt(a) => {
            let key = |c: &syntax::postgres::protobuf::Node| match &c.node {
                Some(N::AlterTableCmd(c)) if is(c.subtype, At::AtAddConstraint) => {
                    matches!(c.def.as_ref().and_then(|d| d.node.as_ref()), Some(N::Constraint(k)) if is(k.contype, ConstrType::ConstrUnique) || is(k.contype, ConstrType::ConstrPrimary))
                }
                _ => false,
            };
            a.cmds.iter().any(key).then(|| a.relation.as_ref().map(named)).flatten()
        }
        _ => None,
    }
}

/// The index a statement drops on a table in `tables`: `drop index`, or a constraint dropped whose
/// index is named for it (a unique constraint, a primary key or an exclusion constraint).
fn dropped_index(tree: Option<&N>, existing: &Existing, tables: &BTreeMap<String, String>) -> Option<Index> {
    match tree? {
        N::DropStmt(d) if is(d.remove_type, ObjectType::ObjectIndex) && !d.concurrent => {
            let [object] = d.objects.as_slice() else { return None };
            let Some(N::List(parts)) = &object.node else { return None };
            let index = existing.indexes.get(&named_parts(&parts.items)?)?;
            tables.values().any(|t| *t == index.table).then(|| index.clone())
        }
        N::AlterTableStmt(a) => {
            let table = tables.get(&named(a.relation.as_ref()?))?;
            let [cmd] = a.cmds.as_slice() else { return None };
            let Some(N::AlterTableCmd(cmd)) = &cmd.node else { return None };
            if !is(cmd.subtype, At::AtDropConstraint) {
                return None;
            }
            existing.indexes.values().find(|i| i.table == *table && i.name == cmd.name && i.key != ' ').cloned()
        }
        _ => None,
    }
}

/// The foreign key a statement drops, on a table of any kind, as (its table, its name, the table it
/// references), and the statements after it that add it again, under whatever name: a foreign key
/// from the same columns to the same columns of the same table.
fn dropped_foreign_key(trees: &[Option<N>], k: usize, existing: &Existing) -> Option<(String, String, String, Vec<usize>)> {
    let Some(N::AlterTableStmt(a)) = trees[k].as_ref() else { return None };
    let table = existing.relations.get(&named(a.relation.as_ref()?))?;
    let [cmd] = a.cmds.as_slice() else { return None };
    let Some(N::AlterTableCmd(cmd)) = &cmd.node else { return None };
    if !is(cmd.subtype, At::AtDropConstraint) {
        return None;
    }
    let key = existing.foreign_keys.get(&(table.clone(), cmd.name.clone()))?;
    let referenced = &key.referenced;
    let names = |list: &[syntax::postgres::protobuf::Node]| -> Vec<String> { list.iter().filter_map(|n| if let Some(N::String(s)) = &n.node { Some(s.sval.clone()) } else { None }).collect() };
    let adds = trees
        .iter()
        .enumerate()
        .skip(k + 1)
        .filter_map(|(m, tree)| {
            let Some(N::AlterTableStmt(b)) = tree else { return None };
            (existing.relations.get(&named(b.relation.as_ref()?)) == Some(table)).then_some(())?;
            let [added] = b.cmds.as_slice() else { return None };
            let Some(N::AlterTableCmd(added)) = &added.node else { return None };
            let Some(N::Constraint(c)) = added.def.as_ref().and_then(|d| d.node.as_ref()) else { return None };
            // The same pairs of columns, in whatever order.
            let pairs = |from: Vec<String>, to: Vec<String>| -> Option<Vec<(String, String)>> {
                (from.len() == to.len() && !from.is_empty()).then(|| {
                    let mut pairs: Vec<(String, String)> = from.into_iter().zip(to).collect();
                    pairs.sort();
                    pairs
                })
            };
            let same = pairs(names(&c.fk_attrs), names(&c.pk_attrs)).is_some_and(|p| Some(p) == pairs(key.columns.clone(), key.referenced_columns.clone()));
            (is(added.subtype, At::AtAddConstraint) && is(c.contype, ConstrType::ConstrForeign) && existing.relations.get(&named(c.pktable.as_ref()?)) == Some(referenced) && same).then_some(m)
        })
        .collect();
    Some((table.clone(), cmd.name.clone(), referenced.clone(), adds))
}

/// Whether a statement does something to `table` that its index or constraint `name`, kept a while
/// longer, would change: drops or retypes a column, rewrites the table, moves, renames or drops it,
/// or renames `name` or another constraint to it. A column renamed takes its indexes with it.
fn disturbs(tree: Option<&N>, table: &str, name: &str, tables: &BTreeMap<String, String>) -> bool {
    let names = |r: Option<&RangeVar>| r.and_then(|r| tables.get(&named(r))).is_some_and(|t| t == table);
    match tree {
        Some(N::AlterTableStmt(a)) if names(a.relation.as_ref()) => a.cmds.iter().any(|cmd| {
            let Some(N::AlterTableCmd(cmd)) = &cmd.node else { return true };
            // Clustered on, or the replica identity: another index is no change to this one.
            if is(cmd.subtype, At::AtClusterOn) {
                return cmd.name == name;
            }
            if let Some(N::ReplicaIdentityStmt(r)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) {
                return r.name == name;
            }
            ![
                At::AtDropCluster,
                At::AtAlterConstraint,
                At::AtAddColumn,
                At::AtColumnDefault,
                At::AtDropNotNull,
                At::AtSetNotNull,
                At::AtSetStatistics,
                At::AtSetOptions,
                At::AtResetOptions,
                At::AtSetStorage,
                At::AtSetCompression,
                At::AtAddConstraint,
                At::AtValidateConstraint,
                At::AtDropConstraint,
                At::AtChangeOwner,
                At::AtSetRelOptions,
                At::AtResetRelOptions,
                At::AtEnableTrig,
                At::AtEnableAlwaysTrig,
                At::AtEnableReplicaTrig,
                At::AtDisableTrig,
                At::AtEnableRowSecurity,
                At::AtDisableRowSecurity,
                At::AtForceRowSecurity,
                At::AtNoForceRowSecurity,
                At::AtAddIdentity,
                At::AtSetIdentity,
                At::AtDropIdentity,
            ]
            .into_iter()
            .any(|ok| is(cmd.subtype, ok))
        }),
        Some(N::DropStmt(d)) => d.objects.iter().any(|o| matches!(&o.node, Some(N::List(parts)) if named_parts(&parts.items).and_then(|n| tables.get(&n)).is_some_and(|t| t == table))),
        Some(N::RenameStmt(r)) => names(r.relation.as_ref()) && !(is(r.rename_type, ObjectType::ObjectColumn) || (is(r.rename_type, ObjectType::ObjectTabconstraint) && r.subname != name && r.newname != name)),
        Some(N::AlterObjectSchemaStmt(o)) => names(o.relation.as_ref()),
        _ => false,
    }
}

/// The names of the relations and constraints a statement makes or renames to.
fn names_made(tree: Option<&N>) -> Vec<String> {
    let rel = |r: &Option<RangeVar>| r.as_ref().map(|r| r.relname.clone());
    let constraint = |n: &syntax::postgres::protobuf::Node| match &n.node {
        Some(N::Constraint(c)) if !c.conname.is_empty() => Some(c.conname.clone()),
        _ => None,
    };
    match tree {
        Some(N::IndexStmt(i)) => vec![i.idxname.clone()],
        Some(N::CreateStmt(c)) => rel(&c.relation)
            .into_iter()
            .chain(c.table_elts.iter().flat_map(|e| match &e.node {
                Some(N::ColumnDef(d)) => d.constraints.iter().filter_map(constraint).collect(),
                _ => constraint(e).into_iter().collect::<Vec<_>>(),
            }))
            .chain(c.constraints.iter().filter_map(constraint))
            .collect(),
        Some(N::CreateSeqStmt(c)) => rel(&c.sequence).into_iter().collect(),
        Some(N::ViewStmt(v)) => rel(&v.view).into_iter().collect(),
        Some(N::CompositeTypeStmt(c)) => rel(&c.typevar).into_iter().collect(),
        Some(N::CreateTableAsStmt(c)) => c.into.as_ref().and_then(|i| i.rel.as_ref()).map(|r| r.relname.clone()).into_iter().collect(),
        Some(N::RenameStmt(r)) => vec![r.newname.clone()],
        Some(N::AlterTableStmt(a)) => a
            .cmds
            .iter()
            .filter_map(|c| match &c.node {
                Some(N::AlterTableCmd(c)) if is(c.subtype, At::AtAddConstraint) => c.def.as_deref().and_then(constraint),
                _ => None,
            })
            .collect(),
        _ => vec![],
    }
}

/// A name written with its schema, as (the schema, the name), each as the server stores it.
fn split_qualified(name: &str) -> Option<(String, String)> {
    let parsed = syntax::postgres::parse(&format!("select * from {name}"), 0).ok()?;
    let [raw] = parsed.protobuf.stmts.as_slice() else { return None };
    let Some(N::SelectStmt(select)) = raw.stmt.as_ref()?.node.as_ref() else { return None };
    let [from] = select.from_clause.as_slice() else { return None };
    let Some(N::RangeVar(r)) = &from.node else { return None };
    (!r.schemaname.is_empty()).then(|| (r.schemaname.clone(), r.relname.clone()))
}

/// Whether a statement gives `table` a constraint named `name`: adds one, or renames one to it.
fn takes_constraint_name(tree: Option<&N>, table: &str, name: &str, tables: &BTreeMap<String, String>) -> bool {
    let on = |r: Option<&RangeVar>| r.and_then(|r| tables.get(&named(r))).is_some_and(|t| t == table);
    match tree {
        Some(N::AlterTableStmt(a)) if on(a.relation.as_ref()) => a.cmds.iter().any(|c| match &c.node {
            Some(N::AlterTableCmd(c)) if is(c.subtype, At::AtAddConstraint) => matches!(c.def.as_ref().and_then(|d| d.node.as_ref()), Some(N::Constraint(k)) if k.conname == name),
            _ => false,
        }),
        Some(N::RenameStmt(r)) => is(r.rename_type, ObjectType::ObjectTabconstraint) && on(r.relation.as_ref()) && r.newname == name,
        _ => false,
    }
}

/// Whether a statement names the index `name`: alters, renames or comments on it, clusters its
/// table on it, makes it the replica identity, or adds a constraint over it.
fn names_index(tree: Option<&N>, name: &str) -> bool {
    match tree {
        Some(N::AlterTableStmt(a)) => {
            a.relation.as_ref().is_some_and(|r| r.relname == name)
                || a.cmds.iter().any(|c| match &c.node {
                    Some(N::AlterTableCmd(c)) => {
                        (is(c.subtype, At::AtClusterOn) && c.name == name)
                            || match c.def.as_ref().and_then(|d| d.node.as_ref()) {
                                Some(N::ReplicaIdentityStmt(r)) => r.name == name,
                                Some(N::Constraint(k)) => k.indexname == name,
                                _ => false,
                            }
                    }
                    _ => false,
                })
        }
        Some(N::CommentStmt(c)) if is(c.objtype, ObjectType::ObjectIndex) => {
            matches!(c.object.as_deref().and_then(|o| o.node.as_ref()), Some(N::List(l)) if l.items.last().is_some_and(|i| matches!(&i.node, Some(N::String(s)) if s.sval == name)))
        }
        Some(N::RenameStmt(r)) => is(r.rename_type, ObjectType::ObjectIndex) && r.relation.as_ref().is_some_and(|x| x.relname == name),
        _ => false,
    }
}

/// A name for an index built while the one it replaces is still there: the index's own with
/// `_new` after it, or `_new2` and on where one of those is taken, cut to fit 63 bytes.
fn temporary(name: &str, taken: &mut BTreeSet<String>) -> String {
    let mut n = 1;
    loop {
        let suffix = if n == 1 { "_new".to_string() } else { format!("_new{n}") };
        let candidate = format!("{}{suffix}", cut(name, 63 - suffix.len()));
        if taken.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

/// `plan`'s statements as files that hold no lock blocking writes to a table in `existing` (one
/// that already has rows) while they read every row: where any statement does, the files in order,
/// comments kept with the statement they come before; `None` where the plan holds no such lock.
/// An index (or a key's) the plan drops on a table it builds another on goes once that one is
/// built: where the new one takes its name, the new one is built under a temporary name and takes
/// it in the same transaction as the drop. Split `check` and `set not null` constraints get a
/// lock-free `do` pre-check at the top of their file by default ([`lock_safe_with`]).
pub fn lock_safe(plan: &Plan, existing: &Existing) -> Option<Vec<Vec<String>>> {
    lock_safe_with(plan, existing, true)
}

/// [`lock_safe`] with `strict_checks` choosing whether eligible split `check` and `set not null`
/// constraints prepend a lock-free `do` pre-check at the top of the file that adds them `not valid`.
pub fn lock_safe_with(plan: &Plan, existing: &Existing, strict_checks: bool) -> Option<Vec<Vec<String>>> {
    // A statement's tree is cloned and dropped here, a level at a time.
    syntax::postgres::on_deep_stack(|| plan_lock_safe(plan, existing, true, strict_checks))
}

/// `lock_safe`, but with each index the plan drops dropped where the plan has it, before what
/// replaces it is built: for a plan whose replacements, built first, don't reach its target.
pub fn lock_safe_dropping_first(plan: &Plan, existing: &Existing) -> Option<Vec<Vec<String>>> {
    lock_safe_dropping_first_with(plan, existing, true)
}

/// [`lock_safe_dropping_first`] with `strict_checks` controlling pre-checks.
pub fn lock_safe_dropping_first_with(plan: &Plan, existing: &Existing, strict_checks: bool) -> Option<Vec<Vec<String>>> {
    syntax::postgres::on_deep_stack(|| plan_lock_safe(plan, existing, false, strict_checks))
}

/// Records what an earlier statement in the same file changes that would make a top-of-file `do`
/// pre-check run against a table, column, function, type, or search path that does not match what
/// the check expects yet. `tainted_resolution` tracks schema/search-path changes that affect even
/// simple `col is not null` table lookups; `tainted_env` tracks functions, types, sequences, and
/// other objects referenced by general `check` expressions.
fn record_precheck_taint(
    tree: Option<&N>,
    tables: &BTreeMap<String, String>,
    tainted_tables: &mut BTreeSet<String>,
    tainted_columns: &mut BTreeSet<String>,
    tainted_env: &mut bool,
    tainted_resolution: &mut bool,
) {
    let Some(node) = tree else { return };
    match node {
        N::AlterTableStmt(a) => {
            let table = a.relation.as_ref().map(named).and_then(|r| tables.get(&r).cloned());
            for cmd in &a.cmds {
                let Some(N::AlterTableCmd(cmd)) = &cmd.node else { continue };
                if is(cmd.subtype, At::AtAddColumn) {
                    if let Some(t) = &table {
                        tainted_tables.insert(t.clone());
                    }
                    if let Some(N::ColumnDef(col)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) {
                        if !col.colname.is_empty() {
                            tainted_columns.insert(col.colname.clone());
                        }
                    }
                } else if is(cmd.subtype, At::AtDropColumn) || is(cmd.subtype, At::AtAlterColumnType) || is(cmd.subtype, At::AtSetExpression) || is(cmd.subtype, At::AtDropExpression) {
                    if let Some(t) = &table {
                        tainted_tables.insert(t.clone());
                    }
                    if !cmd.name.is_empty() {
                        tainted_columns.insert(cmd.name.clone());
                    }
                } else if is(cmd.subtype, At::AtAddInherit) || is(cmd.subtype, At::AtDropInherit) {
                    if let Some(t) = &table {
                        tainted_tables.insert(t.clone());
                    }
                    // Inheritance changes also change which rows `select 1 from <parent>` scans.
                    if let Some(N::RangeVar(parent)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) {
                        if let Some(p) = tables.get(&named(parent)) {
                            tainted_tables.insert(p.clone());
                        }
                    }
                } else if is(cmd.subtype, At::AtAttachPartition) || is(cmd.subtype, At::AtDetachPartition) {
                    if let Some(t) = &table {
                        tainted_tables.insert(t.clone());
                    }
                    if let Some(N::PartitionCmd(part)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) {
                        if let Some(p) = part.name.as_ref().and_then(|r| tables.get(&named(r))) {
                            tainted_tables.insert(p.clone());
                        }
                    }
                } else if is(cmd.subtype, At::AtAddOf) || is(cmd.subtype, At::AtDropOf) || is(cmd.subtype, At::AtEnableRowSecurity) || is(cmd.subtype, At::AtForceRowSecurity) {
                    if let Some(t) = &table {
                        tainted_tables.insert(t.clone());
                    }
                }
            }
        }
        N::RenameStmt(r) => {
            if is(r.rename_type, ObjectType::ObjectColumn) {
                if let Some(t) = r.relation.as_ref().map(named).and_then(|n| tables.get(&n)) {
                    tainted_tables.insert(t.clone());
                }
                if !r.subname.is_empty() {
                    tainted_columns.insert(r.subname.clone());
                }
                if !r.newname.is_empty() {
                    tainted_columns.insert(r.newname.clone());
                }
            } else if is(r.rename_type, ObjectType::ObjectTable) {
                if let Some(t) = r.relation.as_ref().map(named).and_then(|n| tables.get(&n)) {
                    tainted_tables.insert(t.clone());
                }
                if !r.newname.is_empty() {
                    tainted_tables.insert(r.newname.clone());
                }
            } else if is(r.rename_type, ObjectType::ObjectSchema) {
                *tainted_env = true;
                *tainted_resolution = true;
            } else if !(is(r.rename_type, ObjectType::ObjectIndex)
                || is(r.rename_type, ObjectType::ObjectTabconstraint)
                || is(r.rename_type, ObjectType::ObjectTrigger)
                || is(r.rename_type, ObjectType::ObjectPolicy)
                || is(r.rename_type, ObjectType::ObjectRule)
                || is(r.rename_type, ObjectType::ObjectView)
                || is(r.rename_type, ObjectType::ObjectMatview))
            {
                // Covers composite attributes (`ObjectAttribute`), types, domains, functions,
                // routines, aggregates, collations, operators, etc.
                *tainted_env = true;
            }
        }
        N::AlterObjectSchemaStmt(o) => {
            if let Some(t) = o.relation.as_ref().map(named).and_then(|n| tables.get(&n)) {
                tainted_tables.insert(t.clone());
            }
            *tainted_env = true;
            *tainted_resolution = true;
        }
        N::CreateSchemaStmt(_) => {
            *tainted_env = true;
            *tainted_resolution = true;
        }
        N::CreateFunctionStmt(_)
        | N::AlterFunctionStmt(_)
        | N::CreateSeqStmt(_)
        | N::AlterSeqStmt(_)
        | N::CreateStmt(_)
        | N::CreateTableAsStmt(_)
        | N::ViewStmt(_)
        | N::CreateEnumStmt(_)
        | N::AlterEnumStmt(_)
        | N::CompositeTypeStmt(_)
        | N::CreateDomainStmt(_)
        | N::AlterDomainStmt(_)
        | N::CreateRangeStmt(_)
        | N::DefineStmt(_)
        | N::CreateCastStmt(_)
        | N::CreateConversionStmt(_)
        | N::CreateOpClassStmt(_)
        | N::CreateOpFamilyStmt(_)
        | N::CreateExtensionStmt(_)
        | N::AlterExtensionStmt(_) => {
            *tainted_env = true;
        }
        N::DropStmt(d) => {
            if is(d.remove_type, ObjectType::ObjectTable) {
                for o in &d.objects {
                    if let Some(N::List(parts)) = &o.node {
                        if let Some(t) = named_parts(&parts.items).and_then(|n| tables.get(&n)) {
                            tainted_tables.insert(t.clone());
                        }
                    }
                }
            } else if is(d.remove_type, ObjectType::ObjectSchema) {
                *tainted_env = true;
                *tainted_resolution = true;
            } else if !(is(d.remove_type, ObjectType::ObjectIndex)
                || is(d.remove_type, ObjectType::ObjectView)
                || is(d.remove_type, ObjectType::ObjectMatview)
                || is(d.remove_type, ObjectType::ObjectTrigger)
                || is(d.remove_type, ObjectType::ObjectPolicy)
                || is(d.remove_type, ObjectType::ObjectRule))
            {
                *tainted_env = true;
            }
        }
        N::VariableSetStmt(v) if v.name.eq_ignore_ascii_case("search_path") => {
            *tainted_env = true;
            *tainted_resolution = true;
        }
        _ => {}
    }
}

/// Places `prechecks` at the top of `current`, after any leading session `set` statements and
/// before every DDL statement (and its attached comments), so they run under `access share` before
/// any table lock is taken.
fn prepend_prechecks(current: &mut Vec<String>, prechecks: &mut Vec<String>) {
    if prechecks.is_empty() {
        return;
    }
    let at = current
        .iter()
        .position(|s| !s.trim_start().to_ascii_lowercase().starts_with("set "))
        .unwrap_or(current.len());
    current.splice(at..at, std::mem::take(prechecks));
}

fn plan_lock_safe(plan: &Plan, existing: &Existing, build_first: bool, strict_checks: bool) -> Option<Vec<Vec<String>>> {
    let trees: Vec<Option<N>> = plan.statements.iter().map(|s| if s.starts_with("--") || s == crate::diff::COMMIT { None } else { parsed(s) }).collect();
    // A table or materialized view the plan makes (again, perhaps partitioned now) holds no rows the
    // plan reads under a lock: none of it is the database's as it stands.
    let made: BTreeSet<String> = trees
        .iter()
        .filter_map(|t| match t {
            Some(N::CreateStmt(c)) => c.relation.as_ref().map(named),
            Some(N::CreateTableAsStmt(c)) => c.into.as_ref().and_then(|i| i.rel.as_ref()).map(named),
            _ => None,
        })
        .map(|name| existing.tables.get(&name).cloned().unwrap_or(name))
        .collect();
    let tables: BTreeMap<String, String> = existing.tables.iter().filter(|(_, t)| !made.contains(*t)).map(|(k, v)| (k.clone(), v.clone())).collect();
    let needs_not_null = needs_not_null(&trees);
    let mut shapes: Vec<Option<Shape>> = plan.statements.iter().zip(&trees).enumerate().map(|(k, (s, t))| (!s.starts_with("--") && s != crate::diff::COMMIT).then(|| shape(k, s, t.as_ref(), &tables, &needs_not_null, &existing.inherited))).collect();

    // Each table's drops of an index or a key wait for its last build, which they then follow in one
    // transaction: the foreign keys on the keys it drops, the drops, what takes each new index in
    // the place of one dropped (renamed from a temporary name, or a key added over it), what names
    // those, then the foreign keys back. A build that takes a dropped one's name is built under a
    // temporary one; an exclusion constraint is never built concurrently, so its drop stays.
    //
    // A unique index or key whose drop can't wait so (a statement between needs it gone) is built
    // again in its drop's transaction, as the plan writes it, and so is every build between the
    // two, which would end that file: built concurrently in a later file, it would leave the table
    // taking rows it refuses, and `on conflict` with no index to name, until that file ran. Its
    // build then blocks writes, which `--blocking` accepts. Each such build leaves the others'
    // waits, which are worked out again without it.
    let drops: Vec<(usize, Index)> = trees.iter().enumerate().filter_map(|(k, t)| dropped_index(t.as_ref(), existing, &tables).map(|i| (k, i))).collect();
    // Every table's, a partitioned one's included, whose indexes the plan builds partition by
    // partition before the parent's.
    let relations: BTreeMap<String, String> = existing.relations.iter().filter(|(_, t)| !made.contains(*t)).map(|(k, v)| (k.clone(), v.clone())).collect();
    let unique_drops: Vec<(usize, Index)> = trees.iter().enumerate().filter_map(|(k, t)| dropped_index(t.as_ref(), existing, &relations).filter(|i| i.unique).map(|i| (k, i))).collect();
    let mut in_place: BTreeSet<usize> = BTreeSet::new();
    let mut waits: BTreeMap<usize, Waits>;
    // The statements that wait for a build, emitted there and not where the plan has them.
    let mut deferred: BTreeSet<usize>;
    // The builds whose finish waits for their table's last build, by that build.
    let mut held: BTreeMap<usize, usize>;
    let mut temporary_names: BTreeMap<usize, String>;
    loop {
        waits = BTreeMap::new();
        deferred = BTreeSet::new();
        held = BTreeMap::new();
        temporary_names = BTreeMap::new();
        if build_first {
            let builds: Vec<(usize, &Build)> = shapes.iter().enumerate().filter_map(|(k, s)| match s {
                Some(Shape::Built(b)) if !in_place.contains(&k) => Some((k, b)),
                _ => None,
            }).collect();
            let mut taken = existing.names.clone();
            taken.extend(trees.iter().flat_map(|t| names_made(t.as_ref())));
            for (k, index) in drops.iter().filter(|(_, i)| i.key != 'x') {
                let Some(at) = builds.iter().filter(|(j, b)| j > k && b.table == index.table).map(|(j, _)| *j).last() else { continue };
                let on: Vec<&(usize, &Build)> = builds.iter().filter(|(j, b)| j > k && *j <= at && b.table == index.table).collect();
                let renamed: Vec<usize> = on.iter().filter(|(_, b)| b.name == index.name).map(|(j, _)| *j).collect();
                if on.iter().any(|(j, b)| renamed.contains(j) && (!b.renamable() || temporary_names.contains_key(j))) {
                    continue;
                }
                // Nothing between may need it gone: a column it covers dropped, its name taken. What
                // names the new one after it is built follows the swap.
                let follows = |m: usize| renamed.first().is_some_and(|j| m > *j) && names_index(trees[m].as_ref(), &index.name);
                if (k + 1..at).any(|m| !follows(m) && disturbs(trees[m].as_ref(), &index.table, &index.name, &tables)) || (k + 1..=at).any(|m| !renamed.contains(&m) && names_made(trees[m].as_ref()).contains(&index.name)) {
                    continue;
                }
                deferred.insert(*k);
                waits.entry(at).or_default().drops.push(*k);
                for j in renamed {
                    temporary_names.insert(j, temporary(&index.name, &mut taken));
                    held.insert(j, at);
                }
                // A primary key is added once the old one is gone.
                if index.key == 'p' {
                    held.extend(on.iter().filter(|(_, b)| b.primary()).map(|(j, _)| (*j, at)));
                }
            }
            // What names an index whose finish waits, between its build and that wait, follows it.
            for (&j, &at) in &held {
                let Some(name) = builds.iter().find(|(b, _)| *b == j).map(|(_, b)| b.name.clone()) else { continue };
                for m in j + 1..at {
                    if !deferred.contains(&m) && names_index(trees[m].as_ref(), &name) {
                        deferred.insert(m);
                        waits.entry(at).or_default().named.push(m);
                    }
                }
            }
            // A foreign key on a key the plan drops goes in the same transaction, where every drop on
            // the key's table waits, and comes back there once its key is in place.
            for k in 0..trees.len() {
                let Some((table, name, referenced, adds)) = dropped_foreign_key(&trees, k, existing) else { continue };
                let on: Vec<&(usize, Index)> = drops.iter().filter(|(d, i)| i.table == referenced && *d > k).collect();
                let Some(at) = waits.iter().find(|(_, w)| on.iter().any(|(d, _)| w.drops.contains(d))).map(|(at, _)| *at) else { continue };
                let relations = &existing.relations;
                if on.iter().any(|(d, _)| !deferred.contains(d)) || (k + 1..at).any(|m| disturbs(trees[m].as_ref(), &table, &name, relations)) {
                    continue;
                }
                // Back in that transaction, under whatever name, but where a statement between them
                // changes either table.
                let moving: Vec<usize> = adds
                    .into_iter()
                    .filter(|added| !deferred.contains(added))
                    .filter(|&added| {
                        let between = if added < at { added + 1..at } else { at + 1..added };
                        !between.into_iter().any(|m| disturbs(trees[m].as_ref(), &table, &name, relations) || disturbs(trees[m].as_ref(), &referenced, &name, relations))
                    })
                    .collect();
                // Nor where a statement before the swap that stays where it is gives its table a
                // constraint of its name.
                if (k + 1..=at).any(|m| !moving.contains(&m) && takes_constraint_name(trees[m].as_ref(), &table, &name, relations)) {
                    continue;
                }
                deferred.insert(k);
                let w = waits.entry(at).or_default();
                w.keys.push(k);
                for added in moving {
                    deferred.insert(added);
                    w.back.push(added);
                }
            }
        }
        let mut more = BTreeSet::new();
        for (k, index) in unique_drops.iter().filter(|(k, _)| !deferred.contains(k)) {
            // Up to the last statement that makes a unique index or key on its table again, under
            // whatever name (a key renamed with its column) and in whatever shape (a deferrable key
            // the plan keeps as written): a build between would end the file before it. A parent's
            // index made `on only` holds nothing until its partitions' are attached, at any depth,
            // so after one nothing is built concurrently at all.
            let again = |m: usize| unique_made(trees[m].as_ref()).and_then(|t| relations.get(&t)) == Some(&index.table);
            let Some(j) = (k + 1..shapes.len()).rfind(|&m| again(m)) else { continue };
            let only = (k + 1..=j).any(|m| again(m) && matches!(&trees[m], Some(N::IndexStmt(i)) if i.relation.as_ref().is_some_and(|r| !r.inh)));
            let end = if only { shapes.len() - 1 } else { j };
            more.extend((k + 1..=end).filter(|m| matches!(&shapes[*m], Some(Shape::Built(_))) && !in_place.contains(m)));
        }
        if more.is_empty() {
            break;
        }
        in_place.extend(more);
    }
    for k in in_place {
        shapes[k] = Some(Shape::Kept);
    }

    // A not null that anything but a primary key built concurrently needs first stays where it is.
    // An identity's file reads the table's highest value under its lock, and a table that joins a
    // parent may have left it earlier in the plan: a file of their own would block, or split the two.
    for k in 0..shapes.len() {
        if let Some(Shape::Later(_, _, _, _, Some(j))) = &shapes[k] {
            if deferred.contains(j) || !matches!(&shapes[*j], Some(Shape::Built(b)) if b.primary()) {
                shapes[k] = Some(Shape::Kept);
            }
        }
    }
    // The validations and finishes a primary key needs done before it, by its index: they open the
    // file that adds the key, after its index is built, ahead of any lock that file takes.
    let mut early: BTreeMap<usize, (Vec<String>, Vec<String>)> = BTreeMap::new();
    let mut files: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut file_prechecks: Vec<String> = Vec::new();
    let mut tainted_tables: BTreeSet<String> = BTreeSet::new();
    let mut tainted_columns: BTreeSet<String> = BTreeSet::new();
    let mut tainted_env = false;
    let mut tainted_resolution = false;
    // The last file: every validation first, then what finishes the changes, so that no
    // validation reads a table under the lock a finishing statement before it holds.
    let (mut validations, mut finishes): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    let mut comments: Vec<String> = Vec::new();
    let mut changed = false;
    // The statements that wait for a build, each with the comments above it, and the finishes.
    let mut stash: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut held_finishes: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut emitted: BTreeSet<usize> = BTreeSet::new();
    // The session's settings in force (`set check_function_bodies = off` around functions). Each
    // file is whole on its own: one that ends with a setting still in force resets it, and the
    // file after a lone index build sets it again, since a deploy cut off between the files starts
    // the next run there, in a new session.
    let mut settings: Vec<String> = Vec::new();
    let resets = |settings: &[String]| -> Vec<String> { settings.iter().map(|s| format!("reset {}", setting_name(s))).collect() };
    for (k, statement) in plan.statements.iter().enumerate() {
        if statement.starts_with("--") {
            comments.push(statement.clone());
            continue;
        }
        // Where the plan commits partway (an enum's label added before what uses it), a file ends.
        if statement == crate::diff::COMMIT {
            changed = true;
            current.append(&mut comments);
            if does_something(&current) {
                prepend_prechecks(&mut current, &mut file_prechecks);
                current.extend(resets(&settings));
                files.push(std::mem::take(&mut current));
            } else {
                file_prechecks.clear();
                current.retain(|s| s.starts_with("--"));
            }
            tainted_tables.clear();
            tainted_columns.clear();
            tainted_env = false;
            tainted_resolution = false;
            current.extend(settings.iter().cloned());
            continue;
        }
        let lower = statement.trim_start().to_ascii_lowercase();
        if lower.starts_with("set ") && !lower.starts_with("set local ") {
            let name = setting_name(statement);
            settings.retain(|s| setting_name(s) != name);
            settings.push(statement.clone());
        } else if let Some(name) = lower.strip_prefix("reset ") {
            settings.retain(|s| setting_name(s) != name.trim());
        }
        if emitted.contains(&k) {
            current.append(&mut comments);
            continue;
        }
        if deferred.contains(&k) {
            changed = true;
            let mut with = std::mem::take(&mut comments);
            with.push(statement.clone());
            stash.insert(k, with);
            continue;
        }
        match shapes[k].take() {
            None | Some(Shape::Kept) => {
                current.append(&mut comments);
                current.push(statement.clone());
                record_precheck_taint(trees[k].as_ref(), &tables, &mut tainted_tables, &mut tainted_columns, &mut tainted_env, &mut tainted_resolution);
            }
            Some(Shape::Later(s, validation, finish, precheck, needed)) => {
                changed = true;
                current.append(&mut comments);
                current.push(s);
                match needed {
                    Some(j) => {
                        let e = early.entry(j).or_default();
                        e.0.push(validation);
                        e.1.extend(finish);
                    }
                    None => {
                        validations.push(validation);
                        finishes.extend(finish);
                    }
                }
                if strict_checks {
                    if let Some(p) = precheck {
                        let env_ok = !tainted_resolution && (matches!(p.kind, PrecheckKind::NotNull { .. }) || !tainted_env);
                        let volatile = match &p.kind {
                            PrecheckKind::Check { expr, .. } => expr_called_functions(expr).iter().any(|f| existing.volatile_functions.contains(f)),
                            PrecheckKind::NotNull { .. } => false,
                        };
                        if env_ok
                            && !volatile
                            && !existing.force_rls.contains(&p.table)
                            && !tainted_tables.contains(&p.table)
                            && !p.columns.iter().any(|c| tainted_columns.contains(c))
                        {
                            file_prechecks.push(p.sql());
                        }
                    }
                }
            }
            Some(Shape::Built(build)) => {
                changed = true;
                // What came before goes in a file of its own, unless it is only settings, which
                // the file after this one repeats.
                if does_something(&current) {
                    prepend_prechecks(&mut current, &mut file_prechecks);
                    current.extend(resets(&settings));
                    files.push(std::mem::take(&mut current));
                } else {
                    file_prechecks.clear();
                    current.retain(|s| s.starts_with("--"));
                }
                tainted_tables.clear();
                tainted_columns.clear();
                tainted_env = false;
                tainted_resolution = false;
                let under = temporary_names.get(&k).cloned().unwrap_or_else(|| build.name.clone());
                let mut alone = std::mem::take(&mut current);
                alone.append(&mut comments);
                alone.push(build.create(&under));
                files.push(alone);
                current.extend(settings.iter().cloned());
                if let Some((validated, finished)) = early.remove(&k) {
                    current.extend(validated);
                    current.extend(finished);
                }
                let mut own = build.finish(&under);
                if let Some(&at) = held.get(&k).filter(|&&at| at != k) {
                    held_finishes.entry(at).or_default().append(&mut own);
                }
                let Some(w) = waits.remove(&k) else {
                    current.extend(own);
                    continue;
                };
                for d in w.keys.iter().chain(&w.drops) {
                    current.extend(stash.remove(d).unwrap_or_default());
                    record_precheck_taint(trees[*d].as_ref(), &tables, &mut tainted_tables, &mut tainted_columns, &mut tainted_env, &mut tainted_resolution);
                }
                current.extend(held_finishes.remove(&k).unwrap_or_default());
                current.extend(own);
                for d in &w.named {
                    current.extend(stash.remove(d).unwrap_or_default());
                    record_precheck_taint(trees[*d].as_ref(), &tables, &mut tainted_tables, &mut tainted_columns, &mut tainted_env, &mut tainted_resolution);
                }
                // Each foreign key back, in the shape it has where it stands.
                for d in &w.back {
                    emitted.insert(*d);
                    let text = stash.remove(d).unwrap_or_else(|| vec![plan.statements[*d].clone()]);
                    match shapes[*d].take() {
                        Some(Shape::Later(s, validation, finish, _, _)) => {
                            current.extend(text.iter().filter(|t| t.starts_with("--")).cloned());
                            current.push(s);
                            validations.push(validation);
                            finishes.extend(finish);
                        }
                        _ => current.extend(text),
                    }
                }
            }
        }
    }
    current.append(&mut comments);
    if !changed {
        return None;
    }
    if does_something(&current) {
        prepend_prechecks(&mut current, &mut file_prechecks);
        files.push(current);
    }
    if !validations.is_empty() {
        validations.extend(finishes);
        files.push(validations);
    }
    Some(files)
}

/// The name a `set` statement sets, in lowercase: `check_function_bodies`.
fn setting_name(statement: &str) -> String {
    let lower = statement.trim_start().to_ascii_lowercase();
    let rest = lower.strip_prefix("set ").unwrap_or(&lower).trim_start();
    let rest = rest.strip_prefix("session ").unwrap_or(rest).trim_start();
    rest.split(['=', ' ']).next().unwrap_or_default().to_string()
}

/// Whether statements change anything: more than comments and the session's settings.
fn does_something(statements: &[String]) -> bool {
    statements.iter().any(|s| {
        let lower = s.trim_start().to_ascii_lowercase();
        !s.starts_with("--") && !lower.starts_with("set ") && !lower.starts_with("reset ")
    })
}

/// The files' texts, as `reylo migrate new` writes them: what the plan loses as comments at the top
/// of the first that drops anything, then each statement.
pub fn file_texts(plan: &Plan, files: &[Vec<String>]) -> Vec<String> {
    // What the plan loses heads the first file past its commits, which drops it: the files before
    // each hold only an enum's new labels.
    let commits = plan.statements.iter().filter(|s| *s == crate::diff::COMMIT).count();
    let losing = commits.min(files.len().saturating_sub(1));
    files
        .iter()
        .enumerate()
        .map(|(k, statements)| {
            let mut head = Plan { statements: statements.clone(), ..Plan::default() };
            if k == losing {
                head.losses = plan.losses.clone();
                head.narrowings = plan.narrowings.clone();
            }
            head.sql()
        })
        .collect()
}

/// The column named by a `check (<col> is not null)` or `check (<col> is distinct from null)`
/// expression, if `expr` has one of those shapes.
fn not_null_expr_column(expr: Option<&syntax::postgres::protobuf::Node>) -> Option<String> {
    let arg = match expr?.node.as_ref()? {
        N::NullTest(nt) if nt.nulltesttype == syntax::postgres::protobuf::NullTestType::IsNotNull as i32 => nt.arg.as_deref()?,
        N::AExpr(e) if e.kind == syntax::postgres::protobuf::AExprKind::AexprDistinct as i32 && matches!(e.rexpr.as_deref().and_then(|r| r.node.as_ref()), Some(N::AConst(c)) if c.isnull) => e.lexpr.as_deref()?,
        _ => return None,
    };
    let N::ColumnRef(cr) = arg.node.as_ref()? else { return None };
    let [field] = cr.fields.as_slice() else { return None };
    match &field.node {
        Some(N::String(s)) => Some(s.sval.clone()),
        _ => None,
    }
}

/// Whether `files` adds an unguarded, unvalidated `check` or `not null` constraint (`not valid`)
/// on a surviving table in `existing` and validates it in a later file. A check preceded in the
/// same file by Reylo's lock-free `do` pre-check already fails and rolls back before `add
/// constraint` runs, so it is not flagged here.
pub fn has_unvalidated_check(files: &[String], existing: &Existing) -> bool {
    if existing.relations.is_empty() || files.len() < 2 {
        return false;
    }
    syntax::postgres::on_deep_stack(|| {
        let mut made: BTreeSet<String> = BTreeSet::new();
        let mut added: Vec<(usize, String, String)> = Vec::new();
        let mut validated: Vec<(usize, String, String)> = Vec::new();
        for (file_idx, sql) in files.iter().enumerate() {
            let Ok(result) = syntax::postgres::parse(sql, 0) else { continue };
            let mut guarded_checks: BTreeSet<(String, String)> = BTreeSet::new();
            let mut guarded_not_nulls: BTreeSet<(String, String)> = BTreeSet::new();
            for raw in &result.protobuf.stmts {
                match raw.stmt.as_ref().and_then(|s| s.node.as_ref()) {
                    Some(N::DoStmt(_)) => {
                        let (at, len) = (raw.stmt_location.max(0) as usize, raw.stmt_len.max(0) as usize);
                        let text = sql.get(at..if len == 0 { sql.len() } else { (at + len).min(sql.len()) }).unwrap_or_default();
                        if let Some(pre) = crate::sql::parse_check_precheck(text) {
                            let qualified = match &pre.schema {
                                Some(s) => format!("{}.{}", quote_ident(s), quote_ident(&pre.table)),
                                None => quote_ident(&pre.table),
                            };
                            let table = existing.relations.get(&qualified).cloned().unwrap_or(qualified);
                            if let Some(con) = pre.constraint {
                                guarded_checks.insert((table.clone(), con));
                            }
                            if let Some(col) = pre.column {
                                guarded_not_nulls.insert((table, col));
                            }
                        }
                    }
                    Some(N::CreateStmt(c)) => {
                        if let Some(rel) = c.relation.as_ref().map(named) {
                            made.insert(existing.relations.get(&rel).cloned().unwrap_or(rel));
                        }
                    }
                    Some(N::CreateTableAsStmt(c)) => {
                        if let Some(rel) = c.into.as_ref().and_then(|i| i.rel.as_ref()).map(named) {
                            made.insert(existing.relations.get(&rel).cloned().unwrap_or(rel));
                        }
                    }
                    Some(N::AlterTableStmt(a)) => {
                        let Some(rel) = a.relation.as_ref().map(named) else { continue };
                        let Some(table) = existing.relations.get(&rel) else { continue };
                        for cmd in &a.cmds {
                            let Some(N::AlterTableCmd(cmd)) = &cmd.node else { continue };
                            if is(cmd.subtype, At::AtAddConstraint) {
                                let Some(N::Constraint(c)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) else { continue };
                                if (is(c.contype, ConstrType::ConstrCheck) || is(c.contype, ConstrType::ConstrNotnull)) && c.skip_validation && !c.conname.is_empty() {
                                    let guarded = guarded_checks.contains(&(table.clone(), c.conname.clone()))
                                        || not_null_expr_column(c.raw_expr.as_deref()).or_else(|| match c.keys.as_slice() {
                                            [k] if is(c.contype, ConstrType::ConstrNotnull) => match &k.node {
                                                Some(N::String(s)) => Some(s.sval.clone()),
                                                _ => None,
                                            },
                                            _ => None,
                                        }).is_some_and(|col| guarded_not_nulls.contains(&(table.clone(), col)));
                                    if !guarded {
                                        added.push((file_idx, table.clone(), c.conname.clone()));
                                    }
                                }
                            } else if is(cmd.subtype, At::AtValidateConstraint) && !cmd.name.is_empty() {
                                validated.push((file_idx, table.clone(), cmd.name.clone()));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        added.iter().any(|(add_file, table, name)| {
            !made.contains(table) && validated.iter().any(|(val_file, vtable, vname)| val_file > add_file && vtable == table && vname == name)
        })
    })
}

/// A lock a statement holds on a table that already has rows, for as long as it reads them all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hazard {
    /// The table, as the database names it.
    pub table: String,
    /// What it does, as a sentence's predicate: `rewrites users, …`.
    pub what: String,
}

/// What names, in a comment of a migration's file, a table it blocks writes to: `-- blocks writes: users`,
/// beside `-- loses data: users.bio`. `reylo migrate new --blocking` heads the file with one for each, and a
/// dry run fails on a migration that blocks a table its file doesn't name.
const BLOCKS: &str = "blocks writes";

/// Those lines for `tables`, one each.
pub(crate) fn blocks_lines<'a>(tables: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut lines = Vec::new();
    for table in tables {
        let line = crate::lint::stating(BLOCKS, table);
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    lines
}

/// Which of `blocked` a file names in no such line. A line with a schema is that table's. Any other is
/// the table the database prints so, else the only one left of that name: which it prints without
/// turns on its search_path, which another database need not share.
fn unsaid(sql: &str, blocked: Vec<(&str, Table)>, d: Dialect) -> BTreeSet<String> {
    let lines: Vec<(&str, Vec<String>)> = crate::lint::stated(sql, BLOCKS, d).into_iter().map(|line| (line, crate::commands::name_parts(line, d))).collect();
    let mut left: BTreeMap<&str, Table> = blocked.into_iter().collect();
    // A MySQL database is its own only schema.
    let (bare, whole): (Vec<_>, Vec<_>) = lines.iter().partition(|(_, parts)| parts.len() < 2 || d == Dialect::Mysql);
    left.retain(|_, t| !whole.iter().any(|(_, parts)| parts[parts.len() - 2..] == [t.schema.as_str(), t.name.as_str()]));
    for (line, parts) in bare {
        let name = parts.last().map(|name| if d == Dialect::Mysql { name.to_lowercase() } else { name.clone() });
        let of: Vec<&str> = left.iter().filter(|(shown, t)| *shown == line || Some(&t.name) == name.as_ref()).map(|(shown, _)| *shown).collect();
        let shown = of.iter().find(|shown| *shown == line || crate::commands::name_parts(shown, d).len() == 1);
        if let Some(shown) = shown.or(of.first().filter(|_| of.len() == 1)) {
            left.remove(*shown);
        }
    }
    left.into_keys().map(String::from).collect()
}

/// What running a file said of its locks.
#[derive(Debug, Default)]
pub(crate) struct Watched {
    /// The locks it holds on a table with rows for as long as it reads them all.
    pub hazards: Vec<Hazard>,
    /// Those it holds as surely, which `migrate new` writes without asking: said there, and named at
    /// the file's top all the same.
    pub told: Vec<Hazard>,
    /// Those it may hold: where the database couldn't be asked, or where Postgres may skip the read.
    /// Said, never refused.
    pub unknown: Vec<Hazard>,
    /// The tables whose writes wait as the database itself says, those above among them: [`Files::run`]
    /// adds the rest to `told`, or to `unknown`.
    waits: Vec<Wait>,
    /// The tables of `hazards` and `told` its file names in no `-- blocks writes:` line ([`Files::run`]).
    pub unsaid: BTreeSet<String>,
}

/// A table whose writes wait while a file reads every row of `read`, as the database says ([`observed`](crate::observed)).
#[derive(Debug)]
struct Wait {
    hazard: Hazard,
    read: String,
    sure: bool,
}

impl Watched {
    /// Takes in what another run said that this one didn't.
    pub fn add(&mut self, more: Watched) {
        for (had, found) in [(&mut self.hazards, more.hazards), (&mut self.told, more.told), (&mut self.unknown, more.unknown)] {
            for hazard in found {
                if !had.contains(&hazard) {
                    had.push(hazard);
                }
            }
        }
    }

    /// Leaves out what it says of the tables `made`, where no write waits.
    fn without(mut self, made: &BTreeSet<String>, d: Dialect) -> Watched {
        for found in [&mut self.hazards, &mut self.told, &mut self.unknown] {
            found.retain(|h| !made.contains(&if d == Dialect::Mysql { h.table.to_lowercase() } else { h.table.clone() }));
        }
        self
    }
}

/// What each file of a change was seen to hold on either of two replays, as far as the longer one ran.
pub(crate) fn on_either(mut one: Vec<Watched>, other: Vec<Watched>) -> Vec<Watched> {
    for (k, found) in other.into_iter().enumerate() {
        match one.get_mut(k) {
            Some(had) => had.add(found),
            None => one.push(found),
        }
    }
    one
}

/// A table as the catalog has it.
#[derive(Clone, Default)]
struct Table {
    /// Its schema, on Postgres, and its name, in lowercase on MySQL.
    schema: String,
    name: String,
    /// On Postgres, its oid, which a rename keeps, and that of the partitioned table it is part of, else
    /// its own.
    oid: String,
    root: String,
}

/// A change's files, run in turn as `deploy` runs them, each with what it blocks ([`run_watched`]):
/// the one reading behind what `migrate new` refuses, what it writes at the top of a file and what a
/// dry run holds a file to. Nothing is said of a table an earlier file made under a name new to the
/// database, since nothing that runs yet writes to it. One made under the name of a table that was
/// there, as a copy swapped for it is, takes its writes.
pub(crate) struct Files {
    /// The tables there before the first file, as a hazard names one (in lowercase on MySQL), and the
    /// views, whose names a table may take with their writers.
    there: BTreeMap<String, Table>,
    /// On MySQL, whose catalog has nothing that tells a table from another of its name, the ones the
    /// files so far made ([`mysql_make_tables`]).
    made: BTreeSet<String>,
}

impl Files {
    pub async fn new(db: &mut Db) -> Result<Files, Error> {
        Ok(Files { there: Files::tables(db).await?, made: BTreeSet::new() })
    }

    pub async fn run(&mut self, db: &mut Db, m: &Migration) -> Result<Watched, Error> {
        let d = db.dialect();
        let before = Files::tables(db).await?;
        let found = run_watched(db, m).await?;
        let named = |t: &Table| self.there.values().any(|x| (&x.schema, &x.name) == (&t.schema, &t.name));
        let new: BTreeSet<String> = if d == Dialect::Mysql {
            mysql_make_tables(&m.sql, &before.keys().cloned().collect(), &mut self.made);
            self.made.iter().filter(|table| !self.there.contains_key(*table)).cloned().collect()
        } else {
            // One the file itself gives the name counts too, and a partition goes by its table's.
            let after = Files::tables(db).await?;
            let old = |t: &Table| {
                let is = |x: &&Table| x.oid == t.oid || x.oid == t.root;
                self.there.values().any(|x| is(&x)) || before.values().filter(is).chain(after.values().filter(is)).any(named)
            };
            before.iter().filter(|(_, t)| !old(t)).map(|(table, _)| table.clone()).collect()
        };
        let mut found = found;
        let is_new = |table: &str| new.contains(&if d == Dialect::Mysql { table.to_lowercase() } else { table.to_string() });
        for Wait { hazard, read, sure } in std::mem::take(&mut found.waits) {
            // A table the files made holds no rows worth waiting for, and one named already is asked of once.
            if is_new(&read) || found.hazards.iter().chain(&found.told).any(|h| h.table == hazard.table) {
                continue;
            }
            if sure {
                found.unknown.retain(|h| h.table != hazard.table);
                found.told.push(hazard);
            } else if !found.unknown.iter().any(|h| h.table == hazard.table) {
                found.unknown.push(hazard);
            }
        }
        let mut found = found.without(&new, d);
        let table = |name: &str| {
            let name = if d == Dialect::Mysql { name.to_lowercase() } else { name.to_string() };
            // One the file renamed before it blocked it has the name the file gives it.
            before.get(&name).cloned().unwrap_or(Table { name, ..Table::default() })
        };
        let blocked = found.hazards.iter().chain(&found.told).map(|h| (h.table.as_str(), table(&h.table))).collect();
        found.unsaid = unsaid(&m.sql, blocked, d);
        Ok(found)
    }

    /// Each table and view, by the name a hazard gives it.
    async fn tables(db: &mut Db) -> Result<BTreeMap<String, Table>, Error> {
        let rows = match db.dialect() {
            Dialect::Postgres if !db.is_dsql() => {
                db.rows(
                    r"select c.oid::regclass::text as t, n.nspname as s, c.relname as n, c.oid::text as o, coalesce(pg_partition_root(c.oid)::oid, c.oid)::text as r
                    from pg_class c join pg_namespace n on n.oid = c.relnamespace
                    where c.relkind in ('r', 'm', 'p', 'v', 'f') and n.nspname <> 'information_schema' and n.nspname not like 'pg\_%'",
                )
                .await?
            }
            Dialect::Mysql => db.rows("select lower(table_name) as t, '' as s, lower(table_name) as n, '' as o, '' as r from information_schema.tables where table_schema = database()").await?,
            _ => vec![],
        };
        Ok(rows.iter().map(|r| (r.text("t").to_string(), Table { schema: r.text("s").to_string(), name: r.text("n").to_string(), oid: r.text("o").to_string(), root: r.text("r").to_string() })).collect())
    }
}

impl From<Vec<Hazard>> for Watched {
    fn from(hazards: Vec<Hazard>) -> Watched {
        Watched { hazards, ..Watched::default() }
    }
}

/// Runs a MySQL file as `deploy` runs it, saying where its `alter table`, on a table that was there
/// before it ran, blocks writes to it while it reads every row. That is MySQL's own answer: the
/// statement is asked for first with `lock=none` ([`Tries::ask`]), which MySQL refuses where the change
/// can't let writes through (a column's type changed, which copies the table, a table partitioned anew,
/// partitions reorganized). Refused, it is asked for with `lock=shared`, which MySQL takes
/// wherever it copies or reads the table, so the change blocks writes while it does. Where MySQL
/// refuses that too, the change takes the exclusive lock of a rename or of keys enabled or disabled,
/// which reads no row, but for `enable keys` on a MyISAM table whose keys are disabled, which rebuilds
/// them from every row while it blocks reads and writes. MySQL answers those alike, so
/// the table's keys and the statement's own clauses tell them apart ([`rebuilds_keys`]). A file that holds its changes under `lock tables`
/// blocks reads and writes for as long as each runs, however MySQL makes it ([`locked_tries`]).
/// The file then runs as written. A try is refused by MySQL's number for a change it can't make with
/// that algorithm or lock (`MYSQL_ONLINE_REFUSED`); one that fails for another reason says nothing of
/// how the statement runs, and one MySQL fails for the moment is asked again ([`Tries`]). Where the
/// tries end unchecked ([`Ended`]), the file still runs as written, and its locks are said to be
/// unchecked beside what the tries found before: a check left unanswered fails nothing.
async fn mysql_watched(db: &mut Db, m: &Migration) -> Result<Watched, Error> {
    let statements = crate::sql::split_statements(&m.sql, Dialect::Mysql);
    let mut found = Watched::default();
    let tried = match statements.len() > 2 && crate::sql::locks_tables(&statements[0]) {
        true => locked_tries(&mut Tries(db), &statements, &mut found).await,
        false => single_try(&mut Tries(db), &statements, &mut found).await,
    };
    match tried {
        Ok(Runs::Already) => {}
        Ok(Runs::AsWritten) => run(db, m).await?,
        Ok(Runs::ReadingKeys(options)) => run_reading_keys(db, &statements, options, &mut found).await?,
        // The file runs as written, with what the tries found before they ended, and its locks unchecked.
        Err(Ended::Unchecked(e)) => {
            run(db, m).await?;
            found.unknown.push(unchecked_locks(&e));
        }
        Err(Ended::Unknown(e)) => return Err(e),
    }
    found.waits = mysql_parents(&statements, &found.hazards);
    Ok(found)
}

/// The parents of the foreign keys a file adds to a table of `found`, one MySQL copies or reads: each
/// takes no new row while the key is checked against the child's.
fn mysql_parents(statements: &[crate::sql::Statement], found: &[Hazard]) -> Vec<Wait> {
    let mut waits: Vec<Wait> = Vec::new();
    for s in statements {
        let Some(child) = altered(&s.text).filter(|child| found.iter().any(|h| h.table.eq_ignore_ascii_case(child))) else { continue };
        let (mut depth, mut key) = (0, false);
        for (k, word) in words_of(&s.tokens).iter().enumerate() {
            match word.as_str() {
                "(" => depth += 1,
                ")" => depth -= 1,
                "," if depth == 0 => key = false,
                "FOREIGN" => key = true,
                // One written with its column, which MySQL reads and leaves out, makes no key.
                "REFERENCES" if key => {
                    // Its name, past the database it may be written with.
                    let at = if s.tokens.get(k + 2).is_some_and(|dot| dot.text == ".") { k + 3 } else { k + 1 };
                    if let Some(table) = s.tokens.get(at).map(unquoted).filter(|parent| !parent.eq_ignore_ascii_case(&child)) {
                        waits.push(Wait { hazard: Hazard { what: format!("reads every row of {child} while it blocks writes to {table}"), table }, read: child.clone(), sure: true });
                    }
                }
                _ => {}
            }
        }
    }
    waits
}

/// How a file runs after its tries.
enum Runs {
    /// They ran it themselves: a statement tried with the lock it was given, which MySQL took.
    Already,
    /// It runs as written.
    AsWritten,
    /// It runs a statement at a time, each `enable keys` read first ([`run_reading_keys`]).
    ReadingKeys(syntax::mysql::Options),
}

/// Why a file's tries ended before each statement had its answer, by the one fact the file's run turns
/// on: whether the shadow is as the tries found it.
#[derive(Debug)]
enum Ended {
    /// It is: MySQL left a step unanswered ([`unanswered`]), or refused a read the tries need. The file
    /// runs as written, its locks unchecked ([`unchecked_locks`]).
    Unchecked(Error),
    /// It may not be: a statement after which MySQL couldn't set the session back, the statement in
    /// place or not, or a copy it wouldn't drop. Nothing more runs on it.
    Unknown(Error),
}

impl From<Refusal> for Ended {
    fn from(refusal: Refusal) -> Ended {
        Ended::Unchecked(refusal.0)
    }
}

/// What a dry run and `migrate new` say of a file whose tries ended unchecked, beside what they found
/// before, as a risk under the migration.
fn unchecked_locks(e: &Error) -> Hazard {
    Hazard { table: String::new(), what: format!("couldn't be checked for what it blocks: {}", e.message.lines().next().unwrap_or_default()) }
}

/// [`mysql_watched`]'s try of a file of one `alter table`, or one index made or dropped, on its table, with `lock=none`, then
/// `lock=shared`.
async fn single_try(db: &mut Tries<'_>, statements: &[crate::sql::Statement], found: &mut Watched) -> Result<Runs, Ended> {
    let [one] = statements else { return Ok(Runs::AsWritten) };
    // An index made or dropped on its own is the `alter table` that makes or drops it.
    let as_alter = index_as_alter(&one.tokens);
    let one = as_alter.as_ref().unwrap_or(one);
    let tried = if crate::sql::alters_table(one) { with_option(&one.text, "lock=none") } else { None };
    let Some((table, _)) = tried else { return Ok(Runs::AsWritten) };
    // A table it makes or renames has no rows.
    if !mysql_tables(db).await?.contains(&table.to_lowercase()) {
        return Ok(Runs::AsWritten);
    }
    let written = &one.text;
    // A statement that names its own lock takes the last it names: a lock that blocks writes is
    // the author's, said as it is, and so is `lock=none`, which runs as written; `lock=default` is
    // tried with each lock in its place.
    let named = named_lock(written);
    let quoted = one.tokens[2].text.starts_with('"');
    match &named {
        Some((lock, ..)) if lock == "SHARED" || lock == "EXCLUSIVE" => {
            let exclusive = lock == "EXCLUSIVE";
            // Nothing is asked of whether it reads a row, so a name in double quotes is given as one that may.
            match quoted {
                false => found.hazards.push(Hazard { what: mysql_hazard(written, &table, exclusive), table }),
                true => found.unknown.push(Hazard { what: format!("may block {} to {table} while it reads every row: it names its own lock", if exclusive { "reads and writes" } else { "writes" }), table }),
            }
            return Ok(Runs::AsWritten);
        }
        Some((lock, ..)) if lock != "DEFAULT" => return Ok(Runs::AsWritten),
        _ => {}
    }
    let with_lock = |lock: &str| match &named {
        Some((_, start, end)) => format!("{}{lock}{}", &written[..*start], &written[*end..]),
        None => with_option(written, &format!("lock={lock}")).map_or_else(|| written.clone(), |(_, tried)| tried),
    };
    // A table in double quotes isn't known to be copied where its engine keeps no rows of its own.
    let sure = !quoted || mysql_engines(db).await?.get(&table.to_lowercase()).is_some_and(|e| holds_rows(e));
    let runs = |told: Told| match told {
        Told::Waited => Runs::AsWritten,
        Told::Ran | Told::Lost(_) => Runs::Already,
    };
    match db.ask(&table, &with_lock("none")).await? {
        Ok(told) => return Ok(runs(told)),
        Err(Refusal(e)) if online_refused(&e) => {}
        // A statement that fails for its own reasons fails the same way as written.
        Err(Refusal(_)) => return Ok(Runs::AsWritten),
    }
    match db.ask(&table, &with_lock("shared")).await? {
        Ok(told) if !sure => {
            found.unknown.push(Hazard { what: format!("may block writes to {table} while it reads every row: its engine may keep no rows of its own"), table });
            Ok(runs(told))
        }
        Ok(told) => {
            found.hazards.push(Hazard { what: mysql_hazard(written, &table, false), table });
            Ok(runs(told))
        }
        Err(Refusal(e)) if online_refused(&e) => {
            let options = mysql_reading(db).await?;
            if rebuilds_keys(db, &table, written, options).await? {
                found.hazards.push(Hazard { what: mysql_hazard(written, &table, true), table });
            }
            Ok(Runs::AsWritten)
        }
        Err(Refusal(_)) => Ok(Runs::AsWritten),
    }
}

/// Runs a file under `lock tables` a statement at a time, reading before each `enable keys` whether it
/// rebuilds the table's keys ([`rebuilds_keys`]); one whose read MySQL leaves unanswered, or refuses,
/// leaves its locks unchecked, and the file runs on.
async fn run_reading_keys(db: &mut Db, statements: &[crate::sql::Statement], options: syntax::mysql::Options, found: &mut Watched) -> Result<(), Error> {
    for s in statements {
        let read = read_alter(&s.text, "", options, |_| None);
        if let Some(table) = read.table.filter(|_| crate::sql::alters_table(s)) {
            match rebuilds_keys(&mut Tries(db), &table, &s.text, options).await {
                Ok(true) => {
                    let rebuild = Hazard { what: mysql_hazard(&read.text, &table, true), table };
                    if !found.hazards.contains(&rebuild) {
                        found.hazards.push(rebuild);
                    }
                }
                Ok(false) => {}
                Err(Ended::Unchecked(e)) => found.unknown.push(unchecked_locks(&e)),
                Err(Ended::Unknown(e)) => return Err(e),
            }
        }
        if let Err(e) = db.script(&s.text).await {
            let _ = db.exec("unlock tables").await;
            return Err(e);
        }
    }
    Ok(())
}

/// [`mysql_watched`] for a file that holds its changes under `lock tables`. Each is tried with
/// `algorithm=instant` on an empty copy of its table, as it was before the file, which MySQL answers as
/// it would the table, but for how many instant changes the table has had: one it can't make by changing
/// the definition alone (it rebuilds or reads the table) blocks. The try leaves out what the statement's
/// grammar says of how it runs ([`Asks`]). One whose answer isn't had, as of a column an earlier
/// statement of the file adds, which the copy lacks, or whose table the file may have made another by
/// then, is given as one that may block. A table's disabled keys are read as each `enable keys` is about
/// to run. A statement's tries that end unchecked end the file's, its copy dropped first, so that the
/// shadow is the one the file runs on.
async fn locked_tries(db: &mut Tries<'_>, statements: &[crate::sql::Statement], found: &mut Watched) -> Result<Runs, Ended> {
    let options = mysql_reading(db).await?;
    let engines = mysql_engines(db).await?;
    let there = mysql_tables(db).await?;
    // With `old_alter_table` on, MySQL copies the table for a change that names no algorithm of its own:
    // read once, for the first statement it decides.
    let mut old_alter: Option<bool> = None;
    // A name no table or view of the database has.
    let copy = (0..).map(|n| format!("__reylo_lock_probe_{n}")).find(|c| !engines.contains_key(c)).expect("a free name");
    // Each table's engine, and whether it has a primary key of its own: without one, InnoDB takes its
    // first unique index on columns that are never null as the table's, which it can't drop in place.
    let keyed: BTreeSet<String> = db.rows("select table_name as t from information_schema.table_constraints where table_schema = database() and constraint_type = 'PRIMARY KEY'").await??.iter().map(|r| r.text("t").to_lowercase()).collect();
    let engine_of = |key: &str| engines.get(key).map(|e| (e.as_str(), keyed.contains(key)));
    // The tables an earlier statement may have made another of, or given the name to another, or taken
    // a check from that the copies keep; and whether one may have of any table.
    let (mut changed, mut renamed, mut unchecked) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let (mut any_changed, mut any_renamed) = (false, false);
    // The indexes each earlier statement dropped or renamed, as one clause list each, which each table's
    // copy takes as the statement did.
    let mut indexes: BTreeMap<String, Vec<Vec<Replay>>> = BTreeMap::new();
    // The tables an earlier statement may have dropped or renamed an index of as the copies can't be
    // told, and whether one may have of any table.
    let (mut unknown_indexes, mut any_unknown_indexes) = (BTreeSet::new(), false);
    for s in statements {
        // An index made or dropped on its own is the `alter table` that makes or drops it.
        let tokens = if options.version == 0 { s.tokens.clone() } else { crate::sql::tokenize_on(&s.text, Dialect::Mysql, options.version.into()) };
        // One the server skips whole changes nothing.
        if tokens.is_empty() {
            continue;
        }
        let as_alter = index_as_alter(&tokens);
        let s = as_alter.as_ref().unwrap_or(s);
        if !crate::sql::alters_table(s) {
            // One that isn't read leaves the indexes of the table it drops one of unknown.
            let words = words_of(&tokens);
            if words.len() > 1 && words[0] == "DROP" && words[1] == "INDEX" {
                any_unknown_indexes = true;
            }
            // A trigger leaves its table as it is.
            let trigger = matches!(s.tokens[0].upper().as_str(), "CREATE" | "DROP") && s.tokens.iter().take(8).any(|t| t.upper() == "TRIGGER") && crate::sql::gates(&s.text, Dialect::Mysql).is_empty();
            any_changed |= !crate::sql::locks_tables(s) && !crate::sql::unlocks_tables(s) && !trigger;
            // A table renamed gives its name to what was another: each pair `a to b`, read by its own
            // names, and where one isn't read, every name.
            if matches!(words_of(&s.tokens).first().map(String::as_str), Some("RENAME")) {
                match renamed_pairs(&s.tokens) {
                    Some(names) => renamed.extend(names),
                    None => any_renamed = true,
                }
            }
            continue;
        }
        let is_itself = |key: &String| !any_renamed && !renamed.contains(key);
        let is_steady = |key: &String| is_itself(key) && !any_changed && !changed.contains(key);
        let read = read_alter(&s.text, &copy, options, |table| is_steady(&table.to_lowercase()).then(|| engine_of(&table.to_lowercase())).flatten());
        let Some(table) = read.table.clone().or_else(|| altered(&s.text)) else { continue };
        let key = table.to_lowercase();
        let steady = is_steady(&key);
        // What MySQL copies the table for, it copies the rows of where its engine keeps them; and what it
        // refuses the copy, it copies the table for, where the copy has no check the table has lost
        // that it couldn't follow.
        let copies_rows = steady && engines.get(&key).is_some_and(|e| holds_rows(e));
        let copies = copies_rows && !unchecked.contains(&key);
        // A table whose engine isn't known only since another table's statement, which keeps its rows.
        let guessable = is_itself(&key) && !changed.contains(&key) && engines.get(&key).is_some_and(|e| holds_rows(e)) && !unchecked.contains(&key);
        // A table the file makes or renames.
        let known = is_itself(&key) && there.contains(&key);
        let indexed = !any_unknown_indexes && !unknown_indexes.contains(&key);
        // Whether the copy has the indexes as the earlier statements left them.
        let mut faithful = true;
        let tried = async {
            if read.old_copies && known && old_alter.is_none() {
                old_alter = Some(db.rows("select cast(@@session.old_alter_table as char) as o").await?.is_ok_and(|rows| rows.first().is_some_and(|r| matches!(r.text("o"), "1" | "ON"))));
            }
            let old = read.old_copies && known && old_alter == Some(true);
            Ok::<_, Ended>(match &read.asks {
                _ if old => copies_rows.then_some(true),
                Some(Asks::Nothing) => Some(false),
                _ if !known => None,
                Some(Asks::Unknown) => None,
                Some(Asks::Copy) => copies_rows.then_some(true),
                Some(Asks::Try(t)) => match make_copy(db, &copy, &table, indexes.get(&key), indexed).await? {
                    Ok(copied) => {
                        faithful = copied.faithful;
                        let refused = copies || t.assumed && engines.get(&key).is_some_and(|e| holds_rows(e)) && !unchecked.contains(&key) || t.guessed && guessable;
                        let (mut answer, failed) = probe(db, &copy, t, refused, copied.stricter).await?;
                        // A copy that took the earlier statements may not take this one where the table would,
                        // as a foreign key to a column the copy alone has changed: the table as it was before
                        // the file is tried instead, and only what MySQL copies it for is taken.
                        if failed && indexes.get(&key).is_some_and(|changes| !changes.is_empty()) {
                            db.exec(&copy_of(&copy, &table)).await??;
                            answer = probe(db, &copy, t, refused, false).await?.0.filter(|blocks| *blocks);
                        }
                        answer
                    }
                    // Where MySQL refuses a copy to try it on, it is taken to block.
                    Err(Refusal(_)) => t.own.is_none().then_some(true),
                },
                // One the grammar doesn't read is tried as its text.
                None => match read_text(&s.text, &copy, options) {
                    None => None,
                    Some(Text::Copy) => copies_rows.then_some(true),
                    Some(Text::Try(tried, own)) => match make_copy(db, &copy, &table, indexes.get(&key), indexed).await? {
                        Ok(copied) => {
                            faithful = copied.faithful;
                            let answer = match db.ask(&copy, &tried).await? {
                                Ok(_) => (!own).then_some(false),
                                Err(Refusal(e)) => (online_refused(&e) && !copied.stricter).then_some(true),
                            };
                            db.exec(&format!("drop table {copy}")).await??;
                            answer
                        }
                        Err(Refusal(_)) => Some(true),
                    },
                },
            })
        }
        .await;
        let answer = match tried {
            Ok(answer) => answer,
            // The tries end here, the copy dropped first where MySQL lets it.
            Err(Ended::Unchecked(e)) => {
                return Err(match db.exec(&format!("drop table if exists {copy}")).await {
                    Ok(Ok(())) => Ended::Unchecked(e),
                    Ok(Err(Refusal(dropped))) | Err(Ended::Unchecked(dropped) | Ended::Unknown(dropped)) => Ended::Unknown(dropped),
                })
            }
            Err(Ended::Unknown(e)) => return Err(Ended::Unknown(e)),
        };
        // What the copy makes instantly, the table may not once it is another, nor where the copy hasn't
        // its indexes as the earlier statements left them.
        let answer = answer.filter(|blocks| *blocks || steady && faithful || read.asks == Some(Asks::Nothing));
        if let Some(name) = read.renames {
            renamed.insert(key.clone());
            // A name past ASCII is matched by the server's own rules for its case, which aren't these.
            any_renamed |= !name.as_ref().is_some_and(|name| name.is_ascii()) || !key.is_ascii();
            renamed.extend(name.map(|name| name.to_lowercase()));
        }
        if read.unchecks {
            unchecked.insert(key.clone());
        }
        if !read.indexes.is_empty() {
            indexes.entry(key.clone()).or_default().push(read.indexes.clone());
        }
        if read.asks.is_none() {
            unknown_indexes.insert(key.clone());
        }
        if !(answer == Some(false) && read.neutral) {
            changed.insert(key);
        }
        let (list, what) = match answer {
            Some(false) => continue,
            Some(true) => (&mut found.hazards, mysql_hazard(&read.text, &table, true)),
            None => (&mut found.unknown, format!("may block reads and writes to {table} while it reads every row: it couldn't be tried as written on an empty copy")),
        };
        let hazard = Hazard { table, what };
        if answer.is_some() || !list.contains(&hazard) {
            list.push(hazard);
        }
    }
    Ok(match statements.iter().any(|s| switches_keys(&s.text, options) == Some(true)) {
        true => Runs::ReadingKeys(options),
        false => Runs::AsWritten,
    })
}

/// The `alter table` a `create index` or `drop index` statement's tokens (as the server reads them) say,
/// its algorithm and lock among its clauses; none where they aren't read, as for a table named with
/// its database.
fn index_as_alter(tokens: &[crate::sql::Token]) -> Option<crate::sql::Statement> {
    let words = words_of(tokens);
    let word = |k: usize| words.get(k).map(String::as_str);
    let (made, at) = match (word(0)?, word(1)?) {
        ("CREATE", "UNIQUE" | "FULLTEXT" | "SPATIAL") => (Some(format!("{} ", tokens[1].text)), 2),
        ("CREATE", _) => (Some(String::new()), 1),
        ("DROP", _) => (None, 1),
        _ => return None,
    };
    if word(at)? != "INDEX" {
        return None;
    }
    let name = &tokens.get(at + 1)?.text;
    let mut k = at + 2;
    // An index type written before the table (`using btree`, or `type btree`), which `alter table` writes
    // before the key parts.
    let mut kind = String::new();
    if made.is_some() && matches!(word(k), Some("USING" | "TYPE")) {
        kind = format!(" {} {}", tokens[k].text, tokens.get(k + 1)?.text);
        k += 2;
    }
    if word(k)? != "ON" || tokens.get(k + 2).is_some_and(|t| t.text == ".") {
        return None;
    }
    let table = &tokens.get(k + 1)?.text;
    // The rest as written, but for the algorithm and lock, which `alter table` takes as clauses: a
    // space only where the text has one, which keeps `->>` and `x'41'` whole.
    let (mut body, mut clauses, mut depth, mut k, mut end) = (String::new(), Vec::new(), 0, k + 2, None);
    while let Some(t) = tokens.get(k) {
        match (depth, word(k)) {
            (0, Some(option @ ("ALGORITHM" | "LOCK"))) => {
                let value = if word(k + 1) == Some("=") { k + 2 } else { k + 1 };
                clauses.push(format!("{}={}", option.to_lowercase(), tokens.get(value)?.text));
                k = value + 1;
                continue;
            }
            _ => {
                depth += match t.text.as_str() {
                    "(" => 1,
                    ")" => -1,
                    _ => 0,
                };
                if end.is_some_and(|end| end < t.start) {
                    body.push(' ');
                }
                body.push_str(&t.text);
                end = Some(t.end);
            }
        }
        k += 1;
    }
    let change = match made {
        Some(unique) => format!("add {unique}index {name}{kind} {body}"),
        None if body.is_empty() => format!("drop index {name}"),
        None => return None,
    };
    let text = std::iter::once(format!("alter table {table} {change}")).chain(clauses).collect::<Vec<_>>().join(", ");
    Some(crate::sql::Statement { tokens: crate::sql::tokenize(&text, Dialect::Mysql), text })
}

/// What MySQL answers `t` with on the empty copy `copy`, which it then drops; and whether it refused the
/// change for another reason than how it would run it. Refused it in place too, MySQL is taken to copy
/// the table where `refused` says so. A copy `stricter` than the table says only what reads every row
/// whatever else the table has: an index built.
async fn probe(db: &mut Tries<'_>, copy: &str, t: &Try, refused: bool, stricter: bool) -> Result<(Option<bool>, bool), Ended> {
    let copies = |blocks: bool| (blocks && !stricter).then_some(true);
    let answer = match db.ask(copy, &t.instant).await? {
        Ok(_) => ((!t.in_place).then_some(false), false),
        Err(Refusal(e)) if online_refused(&e) => match &t.own {
            Some(in_place) => {
                // The ids are read before the change only where whether it rebuilt the table is the
                // answer, and a read MySQL left unanswered ends the tries only where it is.
                let before = match t.beside {
                    Some(false) => innodb_ids(db, copy).await,
                    _ => Ok(None),
                };
                let made = match db.ask(copy, in_place).await? {
                    // Its ids are read from the change made, which MySQL makes in place unasked, as it
                    // can't make it instantly.
                    Ok(Told::Waited) if t.beside == Some(false) => {
                        // With `old_alter_table` on it would copy the table unasked.
                        let old = db.rows("select cast(@@session.old_alter_table as char) as o").await??.first().map_or(String::new(), |r| r.text("o").to_string());
                        db.exec("set session old_alter_table = off").await??;
                        let made = db.script(&unforced(in_place)).await;
                        // A session left without its own setting runs nothing more.
                        match db.exec(&format!("set session old_alter_table = {old}")).await {
                            Ok(Ok(())) => made?,
                            Ok(Err(Refusal(e))) | Err(Ended::Unchecked(e) | Ended::Unknown(e)) => return Err(Ended::Unknown(e)),
                        }
                    }
                    told => told.map(drop),
                };
                match made {
                    Err(Refusal(e)) if online_refused(&e) => (copies(refused), false),
                    Ok(()) => match t.beside {
                        None => (None, false),
                        Some(true) => (Some(true), false),
                        // A table InnoDB rebuilds in place, and an index it builds or builds again, has an
                        // id of its own, in each partition there before: a partition only added or
                        // dropped reads no other's row. Where the ids can't be read, it is taken to read
                        // every row; another engine makes in place only what reads no row.
                        Some(false) => match (before?, innodb_ids(db, copy).await?) {
                            (Some(before), Some(after)) => {
                                // An index dropped takes its id away; one built, or built again, brings one. Where
                                // InnoDB doesn't list a partition's indexes, the table's id says only whether it
                                // was rebuilt: a change tried in place only to see whether it reads no row keeps
                                // its instant try's refusal.
                                let kept: Vec<_> = before.iter().filter_map(|(p, ids)| Some((ids, after.get(p)?))).collect();
                                let listed = kept.iter().all(|((_, indexes), (_, those))| !indexes.is_empty() && !those.is_empty());
                                match !kept.is_empty() && kept.iter().all(|((table, indexes), (now, those))| table == now && those.is_subset(indexes)) {
                                    true if listed || !t.assumed => (Some(false), false),
                                    _ => (copies(true), false),
                                }
                            }
                            _ if !innodb(db, copy).await? => (Some(false), false),
                            _ => (copies(true), false),
                        },
                    },
                    Err(Refusal(_)) => (None, false),
                }
            }
            None => (copies(true), false),
        },
        // The copy has none of the table's foreign keys, nor what an earlier statement made.
        Err(Refusal(_)) => (None, true),
    };
    db.exec(&format!("drop table {copy}")).await??;
    Ok(answer)
}

/// The ids InnoDB gives `table` of the database and each of its indexes, by each of its partitions (or
/// the table where it has none): an index MySQL builds, builds again or rebuilds with the table has a
/// new one. A partition's indexes InnoDB doesn't list, which are then none. None where they can't be
/// read: refused, as without the PROCESS privilege, or of another engine.
async fn innodb_ids(db: &mut Tries<'_>, table: &str) -> Result<Option<BTreeMap<String, (String, BTreeSet<String>)>>, Ended> {
    let name = format!("concat(database(), '/', '{table}')");
    let Ok(rows) = db.rows(&format!("select t.name as p, cast(t.table_id as char) as t, coalesce(cast(i.index_id as char), '') as i from information_schema.innodb_tables t left join information_schema.innodb_indexes i on i.table_id = t.table_id where t.name = {name} or left(t.name, char_length({name}) + 3) = concat({name}, '#p#')")).await? else {
        return Ok(None);
    };
    let mut ids: BTreeMap<String, (String, BTreeSet<String>)> = BTreeMap::new();
    for r in &rows {
        let entry = ids.entry(r.text("p").to_string()).or_insert_with(|| (r.text("t").to_string(), BTreeSet::new()));
        if !r.text("i").is_empty() {
            entry.1.insert(r.text("i").to_string());
        }
    }
    Ok((!ids.is_empty()).then_some(ids))
}

/// Whether `table` of the database is InnoDB's: not where MySQL refuses the read.
async fn innodb(db: &mut Tries<'_>, table: &str) -> Result<bool, Ended> {
    Ok(db.rows(&format!("select engine as e from information_schema.tables where table_schema = database() and table_name = '{table}'")).await?.is_ok_and(|rows| rows.first().is_some_and(|r| r.text("e").eq_ignore_ascii_case("InnoDB"))))
}

/// An in-place try ([`Try::own`]) without the algorithm it opens with, which no other text comes before
/// but the copy's own name.
fn unforced(in_place: &str) -> String {
    let (head, rest) = in_place.split_once("algorithm=inplace").unwrap_or((in_place, ""));
    format!("{head}{}", rest.strip_prefix(", ").or_else(|| rest.strip_prefix(' ')).unwrap_or(rest))
}

/// What a copy took of the earlier statements of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Copied {
    /// Whether it took them all: where it didn't, it may lack what the table has.
    faithful: bool,
    /// Whether it keeps what the table no longer has (a column, the primary key, a table option or a
    /// check an earlier statement changed), for which MySQL may copy it where it wouldn't the table.
    stricter: bool,
}

/// Makes an empty copy of `table` named `copy`, with its columns, indexes, checks and options as the
/// earlier statements of the file that change them (`changes`, each statement's clauses together) left
/// them, where those are `known`. One it couldn't add is left off; and where it couldn't drop or rename
/// one, the copy keeps only its primary key and the indexes MySQL won't drop, as an AUTO_INCREMENT
/// column's, since an index only adds to what MySQL copies a table for, and the table may no longer
/// have one the copy has. A check is the copy's under a name of its own, matched by what it checks.
/// MySQL's refusal to make the copy is the table's own answer; a failure after it ends the file's tries,
/// which drop the copy ([`locked_tries`]).
async fn make_copy(db: &mut Tries<'_>, copy: &str, table: &str, changes: Option<&Vec<Vec<Replay>>>, known: bool) -> Result<Result<Copied, Refusal>, Ended> {
    if let Err(refusal) = db.exec(&copy_of(copy, table)).await? {
        return Ok(Err(refusal));
    }
    let mut copied = Copied { faithful: known, stricter: false };
    // Each index's columns whose drops the copy was left without, by every statement so far.
    let mut gone: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    // Each of the table's checks by the copy's name for it, read where an earlier statement changes one;
    // and the checks an earlier statement added.
    let mut checks = match known && changes.into_iter().flatten().flatten().any(|r| r.check.is_some()) {
        true => check_names(db, copy, table).await?,
        false => None,
    };
    let mut added: BTreeSet<String> = BTreeSet::new();
    for change in changes.into_iter().flatten().filter(|_| known) {
        let mut clauses: Vec<Replay> = Vec::new();
        for replay in change {
            if let Some((name, op)) = &replay.check {
                let key = name.to_lowercase();
                let on_copy = checks.as_ref().and_then(|c| c.get(&key)).cloned();
                match (op, on_copy) {
                    (CheckOp::Add(enforced), _) => {
                        // Left off the copy, which then lacks what the table checks.
                        added.insert(key);
                        copied.faithful &= !enforced;
                        continue;
                    }
                    (op, Some(on_copy)) => {
                        let quoted = format!("`{}`", on_copy.replace('`', "``"));
                        let clause = match op {
                            CheckOp::Alter(true) => format!("alter check {quoted} enforced"),
                            CheckOp::Alter(false) => format!("alter check {quoted} not enforced"),
                            _ => format!("drop check {quoted}"),
                        };
                        if *op == CheckOp::Drop {
                            checks.as_mut().map(|c| c.remove(&key));
                        }
                        clauses.push(Replay { clause, only_if: None, check: None, ..replay.clone() });
                        continue;
                    }
                    // A constraint dropped that is no check of the copy's may be an index.
                    _ if replay.only_if.is_some() => {}
                    // One an earlier statement added is on neither; else the copy keeps it.
                    _ => {
                        copied.stricter |= !added.contains(&key);
                        continue;
                    }
                }
            }
            let has = match &replay.only_if {
                Some(index) if !index.contains('\\') => !db.rows(&format!("select 1 as i from information_schema.statistics where table_schema = database() and table_name = '{copy}' and non_unique = 0 and lower(index_name) = lower('{}') limit 1", index.replace('\'', "''"))).await??.is_empty(),
                _ => true,
            };
            if has {
                clauses.push(replay.clone());
            }
        }
        // A partitioning clause goes last, after the others with no comma.
        let alter = |kept: &[&Replay]| {
            let (last, rest): (Vec<&&Replay>, Vec<&&Replay>) = kept.iter().partition(|r| r.partition);
            let joined = rest.iter().map(|r| r.clause.as_str()).collect::<Vec<_>>().join(", ");
            format!("alter table {copy} {joined}{}", last.iter().map(|r| format!(" {}", r.clause)).collect::<String>())
        };
        // What is kept of an index's columns follows the index as the copy drops or renames it, drops
        // first and each rename from the names before any, as MySQL makes them.
        let follow = |gone: &mut BTreeMap<String, BTreeSet<String>>, applied: &[&Replay]| {
            for (name, _) in applied.iter().filter_map(|r| r.index.as_ref()).filter(|(_, to)| to.is_none()) {
                gone.remove(&name.to_lowercase());
            }
            let moved: Vec<(String, Option<BTreeSet<String>>)> = applied.iter().filter_map(|r| r.index.as_ref()).filter_map(|(name, to)| Some((to.as_ref()?.to_lowercase(), gone.remove(&name.to_lowercase())))).collect();
            for (to, parts) in moved {
                if let Some(parts) = parts {
                    gone.insert(to, parts);
                }
            }
        };
        let all: Vec<&Replay> = clauses.iter().collect();
        if !all.is_empty() && db.exec(&alter(&all)).await?.is_ok() {
            follow(&mut gone, &all);
        } else if !all.is_empty() {
            // An index added on what the copy lacks, as a column the statement adds, is left off it: a
            // copy with fewer of the table's indexes is copied for no change the table isn't. A primary
            // key stays with the one it replaces, and else both stay as they were. A column's change the
            // copy refuses is left off it, the indexes' changes kept.
            let (mut last, mut took) = (all.len(), false);
            let steps: [fn(&Replay) -> bool; 4] = [|r| !r.adds || r.primary, |r| !r.adds && !r.primary, |r| !r.column && (!r.adds || r.primary), |r| !r.column && !r.adds && !r.primary];
            for keep in steps {
                let kept: Vec<&Replay> = all.iter().copied().filter(|r| keep(r)).collect();
                if kept.len() == last {
                    continue;
                }
                last = kept.len();
                if kept.is_empty() || db.exec(&alter(&kept)).await?.is_ok() {
                    took = true;
                    follow(&mut gone, &kept);
                    copied.stricter |= all.iter().any(|r| !keep(r) && r.keeps);
                    // A column whose drop is left off leaves each index the copy has on it without it,
                    // which MySQL drops once it is on no other column, as the table has lost it.
                    let dropped: Vec<String> = all.iter().filter(|r| !keep(r)).filter_map(|r| r.drops.as_deref()).map(str::to_lowercase).collect();
                    if !dropped.is_empty() {
                        let mut parts: BTreeMap<String, Vec<String>> = BTreeMap::new();
                        for r in db.rows(&format!("select index_name as i, coalesce(column_name, '') as c from information_schema.statistics where table_schema = database() and table_name = '{copy}' and index_name <> 'PRIMARY'")).await?? {
                            parts.entry(r.text("i").to_lowercase()).or_default().push(r.text("c").to_lowercase());
                        }
                        for (index, columns) in parts {
                            let without = gone.entry(index.clone()).or_default();
                            without.extend(columns.iter().filter(|c| dropped.contains(c)).cloned());
                            if columns.iter().all(|c| without.contains(c)) {
                                // One MySQL refuses to drop stays on the copy.
                                let _ = db.exec(&format!("alter table {copy} drop index `{}`", index.replace('`', "``"))).await?;
                                gone.remove(&index);
                            }
                        }
                    }
                    break;
                }
            }
            if !took {
                copied.stricter |= all.iter().any(|r| r.keeps);
                strip(db, copy).await?;
                return Ok(Ok(Copied { faithful: false, ..copied }));
            }
            copied.faithful = false;
        }
    }
    if !known {
        strip(db, copy).await?;
        return Ok(Ok(Copied { faithful: false, stricter: true }));
    }
    Ok(Ok(copied))
}

/// Each check of `table` by its name in lowercase, with the name the copy `copy` has for it, matched by
/// what it checks and whether it is enforced; None where they can't be read.
async fn check_names(db: &mut Tries<'_>, copy: &str, table: &str) -> Result<Option<BTreeMap<String, String>>, Ended> {
    if table.contains('\\') {
        return Ok(None);
    }
    let Ok(rows) = db.rows(&format!("select tc.table_name as t, tc.constraint_name as n, concat(tc.enforced, ' ', cc.check_clause) as c from information_schema.table_constraints tc join information_schema.check_constraints cc on cc.constraint_schema = tc.constraint_schema and cc.constraint_name = tc.constraint_name where tc.table_schema = database() and tc.constraint_type = 'CHECK' and tc.table_name in ('{}', '{copy}') order by tc.constraint_name", table.replace('\'', "''"))).await? else {
        return Ok(None);
    };
    let (mut theirs, mut ours) = (Vec::new(), Vec::new());
    for r in &rows {
        let entry = (r.text("n").to_string(), r.text("c").to_string());
        if r.text("t") == copy { ours.push(entry) } else { theirs.push(entry) }
    }
    let mut names = BTreeMap::new();
    for (name, clause) in theirs {
        let Some(at) = ours.iter().position(|(_, c)| *c == clause) else { return Ok(None) };
        names.insert(name.to_lowercase(), ours.remove(at).0);
    }
    Ok(Some(names))
}

/// Drops each index of `copy` but its primary key that MySQL lets it.
async fn strip(db: &mut Tries<'_>, copy: &str) -> Result<(), Ended> {
    let names = db.rows(&format!("select distinct index_name as i from information_schema.statistics where table_schema = database() and table_name = '{copy}' and index_name <> 'PRIMARY'")).await??;
    for r in names {
        // One MySQL refuses to drop, as an AUTO_INCREMENT column's, stays.
        let _ = db.exec(&format!("alter table {copy} drop index `{}`", r.text("i").replace('`', "``"))).await?;
    }
    Ok(())
}

/// Makes an empty copy of `table` named `copy`.
fn copy_of(copy: &str, table: &str) -> String {
    format!("create table {copy} like `{}`", table.replace('`', "``"))
}

/// The tables and views of a MySQL database, each name in lowercase, with its engine.
async fn mysql_engines(db: &mut Tries<'_>) -> Result<BTreeMap<String, String>, Ended> {
    Ok(db.rows("select table_name as t, coalesce(engine, '') as e from information_schema.tables where table_schema = database()").await??.iter().map(|r| (r.text("t").to_lowercase(), r.text("e").to_string())).collect())
}

/// Whether a MySQL engine keeps a table's rows itself, so that a table made again has each copied: a
/// MERGE table's are its tables' own.
fn holds_rows(engine: &str) -> bool {
    matches!(engine, "InnoDB" | "MyISAM" | "MEMORY" | "ARCHIVE" | "CSV")
}

/// A clause that adds, drops or renames an index or changes a column, which the copies of its table take
/// after the statement that has it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Replay {
    clause: String,
    /// The index it drops, where it drops one only if the copy has that index.
    only_if: Option<String>,
    /// Whether it adds an index.
    adds: bool,
    /// Whether it drops or adds the primary key.
    primary: bool,
    /// Whether it changes a column.
    column: bool,
    /// The column of the table's it drops.
    drops: Option<String>,
    /// The index it drops, or renames and to what.
    index: Option<(String, Option<String>)>,
    /// The check it drops, alters or adds, by its name on the table.
    check: Option<(String, CheckOp)>,
    /// Whether it partitions the table anew, or removes its partitioning, which goes last.
    partition: bool,
    /// Whether the copy without it keeps what the table no longer has: a column it changes, the
    /// primary key, a table option, a check.
    keeps: bool,
}

/// What a clause does to a check the copy may hold under a name of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckOp {
    Drop,
    Alter(bool),
    Add(bool),
}

/// An `alter table` under `lock tables`, as its grammar says it, or its text alone where the grammar
/// doesn't read it.
#[derive(Debug, PartialEq, Eq)]
struct Read {
    /// The table it alters, unquoted; none where its name is qualified, or isn't read.
    table: Option<String>,
    /// Its text as the server reads it: no comment, and each string empty.
    text: String,
    /// Whether it renames the table, and to what where that is read.
    renames: Option<Option<String>>,
    /// Whether it drops a check, or may.
    unchecks: bool,
    /// Its clauses that add, drop or rename an index or change a column, which the copies of its table
    /// take after it.
    indexes: Vec<Replay>,
    /// Whether it leaves what a later change of the table costs as it was: it only adds columns, or
    /// drops or renames what reads no row.
    neutral: bool,
    /// Whether MySQL copies the table for it where `old_alter_table` is on: it names no algorithm of its
    /// own but `default`, and does more than rename the table or switch its keys; a partition or a
    /// tablespace truncated, exchanged, discarded, imported, analyzed, checked or repaired is made apart
    /// from the algorithm.
    old_copies: bool,
    asks: Option<Asks>,
}

/// How it is tried on an empty copy of its table.
#[derive(Debug, PartialEq, Eq)]
enum Asks {
    /// It isn't: it names `algorithm=copy`, or adds an enforced check, which MySQL checks every row for
    /// as it makes the table again, or changes a MyISAM table's checks or switches an InnoDB table's keys
    /// beside another change, which MySQL makes the table again for.
    Copy,
    /// It isn't: on an InnoDB table it only drops foreign keys, checks, constraints and indexes, adds or
    /// alters checks it doesn't enforce and renames indexes, which reads no row, or changes the table's
    /// comment or the next `auto_increment` alone; or it renames the table, or enables keys or disables
    /// them, which the keys' own state answers.
    Nothing,
    /// It isn't: it acts on a partition apart from the algorithm it names (`exchange`, `check`,
    /// `optimize`, `repair`, `analyze`, `import`), which an empty copy says nothing of.
    Unknown,
    /// With its own changes.
    Try(Try),
}

#[derive(Debug, PartialEq, Eq)]
struct Try {
    /// Its changes with `algorithm=instant` in place of the algorithm and the lock it names itself.
    /// MySQL takes the last algorithm a statement names, takes no lock beside `algorithm=instant`, and
    /// makes a change instantly where it can with any lock.
    instant: String,
    /// Whether it asks for `algorithm=inplace` and adds or drops what MySQL then rebuilds the table
    /// for, though it would have made the change instantly.
    in_place: bool,
    /// Where an index's change sits beside the rest, which MySQL then makes in place: whether it builds
    /// an index from every row, else whether it rebuilds the table is read from the copy.
    beside: Option<bool>,
    /// With `algorithm=inplace`, where it names its own algorithm or lock, or its table in double
    /// quotes, or an index's change sits beside the rest: refused that as well, MySQL copies the table,
    /// and else the change may read no row.
    own: Option<String>,
    /// Whether it is tried in place only as an index's change on a table whose engine isn't known:
    /// refused that, MySQL is taken to copy the table, as its instant try refused says.
    guessed: bool,
    /// Whether it is tried in place only to see whether MySQL makes it so with no row read: refused
    /// that, MySQL is taken to copy the table, as its instant try refused says.
    assumed: bool,
}

/// The statements on a partition or a tablespace that MySQL makes apart from the algorithm it would take
/// for the rest, `old_alter_table`'s included.
const APART: &[&str] = &["TRUNCATE", "EXCHANGE", "DISCARD", "IMPORT", "ANALYZE", "CHECK", "REPAIR"];

/// The statements on a partition that run apart from the algorithm they name, and read its rows or
/// another table's.
const PARTITION_ADMIN: &[&str] = &["EXCHANGE", "CHECK", "OPTIMIZE", "REPAIR", "ANALYZE", "IMPORT"];

/// The names a MySQL `rename table a to b, c to d` gives and takes, in lowercase; None where one is
/// qualified or past ASCII, whose case the server matches by its own rules, or it doesn't read so.
fn renamed_pairs(tokens: &[crate::sql::Token]) -> Option<Vec<String>> {
    let words = words_of(tokens);
    let at = match words.get(..2)? {
        [rename, table] if rename == "RENAME" && (table == "TABLE" || table == "TABLES") => 2,
        _ => return None,
    };
    let mut names = Vec::new();
    for pair in tokens[at..].split(|t| t.text == ",") {
        match pair {
            [from, to, into] if to.upper() == "TO" && from.text != "." && into.text != "." && from.text.is_ascii() && into.text.is_ascii() => names.extend([unquoted(from).to_lowercase(), unquoted(into).to_lowercase()]),
            _ => return None,
        }
    }
    (!names.is_empty()).then_some(names)
}

/// Tokens as words, uppercase, and each symbol, name and string as it is written.
fn words_of(tokens: &[crate::sql::Token]) -> Vec<String> {
    tokens.iter().map(|t| if t.kind == crate::sql::TokenKind::Word { t.upper() } else { t.text.clone() }).collect()
}

/// Whether words hold a table's new name (`rename to u`), not a column's or an index's.
fn renames_table(words: &[String]) -> bool {
    words.iter().enumerate().any(|(k, w)| w == "RENAME" && !matches!(words.get(k + 1).map(String::as_str), Some("COLUMN" | "INDEX" | "KEY")))
}

/// What a clause of an `alter table` does to a check, and whether the check is then enforced.
#[derive(Debug, PartialEq, Eq)]
enum Check {
    Drop,
    Add(bool),
    Alter(bool),
}

/// What an `alter table` asks, tried on `copy`.
/// Whether a server of `version` makes an InnoDB table again for its comment or next `auto_increment`
/// changed beside an index's change: 8.0 copies it, and 8.4 rebuilds it before 8.4.13; None past 8.4.
fn options_of_version(version: u32) -> Option<bool> {
    match version {
        ..80413 => Some(true),
        80413..90000 => Some(false),
        _ => None,
    }
}

fn read_alter<'e>(statement: &str, copy: &str, options: syntax::mysql::Options, engine: impl Fn(&str) -> Option<(&'e str, bool)>) -> Read {
    use syntax::mysql::kind_name;
    let version = options.version;
    let tree = syntax::mysql::parse_tree_with(statement, options);
    let kind = |id: u32| kind_name(tree.node(id).kind);
    let words = |id: u32| tree.leaves_of(id).map(|leaf| tree.slice(leaf).to_ascii_uppercase()).collect::<Vec<_>>();
    // Its leaves, apart where the statement has them apart: a comment's version is already read.
    let written = |id: u32, leaf_text: &dyn Fn(u32) -> String| tree.leaves_of(id).fold(String::new(), |out, leaf| format!("{out}{}{}", if out.is_empty() || tree.node(leaf).lead == tree.node(leaf).start { "" } else { " " }, leaf_text(leaf)));
    let text = |id: u32| written(id, &|leaf| tree.slice(leaf).to_string());
    let of = |name: &str| {
        let mut ids: Vec<u32> = (0..tree.nodes.len() as u32).filter(|&id| kind(id) == name).collect();
        ids.sort_by_key(|&id| tree.node(id).start);
        ids
    };
    let begins = |id: u32, first: &str, seconds: &[&str]| matches!(words(id).iter().map(String::as_str).collect::<Vec<_>>()[..], [w, what, ..] if w == first && seconds.contains(&what));
    let name = of("TableName").first().copied();
    let name_of = |id: u32| match tree.leaves_of(id).collect::<Vec<_>>()[..] {
        [leaf] => Some(unquote(tree.slice(leaf))),
        _ => None,
    };
    let table = name.and_then(name_of);
    if !tree.errors.is_empty() {
        let words = words_of(&crate::sql::tokenize(statement, Dialect::Mysql));
        // A name the server's version may not read is the tree's, and else the text's.
        let table = table.filter(|_| !crate::sql::gates(statement, Dialect::Mysql).is_empty());
        return Read { table, text: statement.to_string(), renames: renames_table(&words).then_some(None), unchecks: true, indexes: vec![], neutral: false, old_copies: !words.iter().any(|w| w == "ALGORITHM") && !words.windows(2).any(|w| APART.contains(&w[0].as_str()) && matches!(w[1].as_str(), "PARTITION" | "TABLESPACE")), asks: None };
    }
    let string = |leaf: &str| !leaf.starts_with('`') && (leaf.contains('\'') || leaf.contains('"') && !options.ansi_quotes);
    let plain = written(tree.root, &|leaf| if string(tree.slice(leaf)) { "''".into() } else { tree.slice(leaf).to_string() });
    let mut clauses = of("AlterTableSpec");
    let renames = |id: u32| words(id)[0] == "RENAME" && tree.children(id).iter().any(|&c| kind(c) == "TableName");
    let options_of = |id: u32| tree.children(id).iter().any(|&c| matches!(kind(c), "AlgorithmClause" | "LockClause"));
    let renaming = clauses.iter().rev().find(|&&id| renames(id)).map(|&id| of("TableName").into_iter().find(|&t| tree.node(t).start > tree.node(id).start && tree.node(t).end <= tree.node(id).end).and_then(name_of));
    // What a clause does to a check: drops it, or adds or alters one, enforced or not.
    let check = |id: u32| -> Option<Check> {
        let words = words(id);
        let enforced = !words.ends_with(&["NOT".to_string(), "ENFORCED".to_string()]);
        match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            ["DROP", "CHECK", _] => Some(Check::Drop),
            ["ALTER", "CHECK" | "CONSTRAINT", ..] => Some(Check::Alter(enforced)),
            ["ADD", "CHECK", ..] | ["ADD", "CONSTRAINT", "CHECK", ..] | ["ADD", "CONSTRAINT", _, "CHECK", ..] => Some(Check::Add(enforced)),
            _ => None,
        }
    };
    // A check dropped or no longer enforced goes off the copies too ([`make_copy`]).
    let unchecks = false;
    let single = of("AlterTableSpecSingleOpt").first().copied().filter(|&id| !words(id).is_empty());
    let of_partition = |id: u32, what: &[&str]| what.iter().any(|w| begins(id, w, &["PARTITION"]));
    // An index added, which MySQL builds from every row.
    let builds = |id: u32| {
        let words = words(id);
        let kind = |w: &str| matches!(w, "INDEX" | "KEY" | "UNIQUE" | "FULLTEXT" | "SPATIAL" | "PRIMARY");
        words[0] == "ADD" && (words.get(1).is_some_and(|w| kind(w)) || words.get(1).is_some_and(|w| w == "CONSTRAINT") && words.iter().skip(2).take(2).any(|w| kind(w)))
    };
    // A column's change, which takes the column's indexes with it.
    let column = |id: u32| {
        let words = words(id);
        let second = words.get(1).map(String::as_str);
        match words[0].as_str() {
            "MODIFY" | "CHANGE" => true,
            "RENAME" => second == Some("COLUMN"),
            "ALTER" => !matches!(second, Some("CHECK" | "CONSTRAINT")),
            "DROP" => !matches!(second, Some("INDEX" | "KEY" | "PRIMARY" | "FOREIGN" | "CHECK" | "CONSTRAINT" | "PARTITION")),
            "ADD" => !matches!(second, Some("INDEX" | "KEY" | "UNIQUE" | "FULLTEXT" | "SPATIAL" | "PRIMARY" | "CONSTRAINT" | "FOREIGN" | "CHECK" | "PARTITION")),
            _ => false,
        }
    };
    // A constraint dropped is one of the copy's indexes only where it was the table's: the copy's checks
    // have other names, and it has no foreign key. An index added goes on the copy too, so that what
    // replaces one is there for a later statement; a foreign key doesn't, as the copy has none. Each
    // column's change goes on it, with what that does to the column's indexes.
    // A check's name as the clause writes it, where it has one: `drop check c`, `alter check c …`,
    // `add constraint c check …`.
    let check_name = |id: u32| {
        let leaves: Vec<u32> = tree.leaves_of(id).collect();
        let at = match check(id)? {
            Check::Drop | Check::Alter(_) => 2,
            Check::Add(_) => (words(id).get(1).is_some_and(|w| w == "CONSTRAINT") && words(id).get(2).is_some_and(|w| w != "CHECK")).then_some(2)?,
        };
        leaves.get(at).map(|&leaf| unquote(tree.slice(leaf)))
    };
    // A table option, as its engine, row format or default character set, which a later change of a
    // column may take after.
    let table_option = |id: u32| words(id)[0] == "CONVERT" || of("TableOption").into_iter().any(|o| tree.node(o).start >= tree.node(id).start && tree.node(o).end <= tree.node(id).end);
    let plain_replay = |clause: String| Replay { clause, only_if: None, adds: false, primary: false, column: false, drops: None, index: None, check: None, partition: false, keeps: true };
    let mut indexes: Vec<Replay> = clauses.iter().copied().filter_map(|id| match tree.leaves_of(id).collect::<Vec<_>>()[..] {
        [_, _, name] if begins(id, "DROP", &["CONSTRAINT"]) => (unquote(tree.slice(name)).to_ascii_uppercase() != "PRIMARY").then(|| Replay { clause: format!("drop index {}", tree.slice(name)), only_if: Some(unquote(tree.slice(name))), adds: false, primary: false, column: false, drops: None, index: Some((unquote(tree.slice(name)), None)), check: Some((unquote(tree.slice(name)), CheckOp::Drop)), partition: false, keeps: false }),
        _ if check(id).is_some() => {
            let op = match check(id)? {
                Check::Drop => CheckOp::Drop,
                Check::Alter(enforced) => CheckOp::Alter(enforced),
                Check::Add(enforced) => CheckOp::Add(enforced),
            };
            Some(Replay { check: check_name(id).map(|name| (name, op)), keeps: !matches!(op, CheckOp::Add(_)), ..plain_replay(text(id)) })
        }
        _ if table_option(id) => Some(plain_replay(text(id))),
        _ => {
            let adds = builds(id) && !words(id).iter().any(|w| w == "FOREIGN");
            let primary = begins(id, "DROP", &["PRIMARY"]) || begins(id, "DROP", &["INDEX", "KEY"]) && words(id).iter().any(|w| w.trim_matches(['`', '"']) == "PRIMARY") || adds && words(id).iter().any(|w| w == "PRIMARY");
            let column = column(id);
            let at = if words(id).get(1).is_some_and(|w| w == "COLUMN") { 2 } else { 1 };
            let drops = (column && words(id)[0] == "DROP").then(|| tree.leaves_of(id).nth(at).map(|leaf| unquote(tree.slice(leaf)))).flatten();
            let leaf = |k: usize| tree.leaves_of(id).nth(k).map(|leaf| unquote(tree.slice(leaf)));
            let index = if begins(id, "DROP", &["INDEX", "KEY"]) { leaf(2).map(|name| (name, None)) } else if begins(id, "RENAME", &["INDEX", "KEY"]) { leaf(2).zip(leaf(4)).map(|(from, to)| (from, Some(to))) } else { None };
            let keeps = column && words(id)[0] != "ADD" || primary;
            (begins(id, "DROP", &["INDEX", "KEY", "PRIMARY"]) || begins(id, "RENAME", &["INDEX", "KEY"]) || adds || column).then(|| Replay { clause: text(id), only_if: None, adds, primary, column, drops, index, check: None, partition: false, keeps })
        }
    }).collect();
    // A table partitioned anew, or no longer.
    if let Some(id) = single.filter(|&id| matches!(words(id)[0].as_str(), "PARTITION" | "REMOVE")) {
        indexes.push(Replay { partition: true, ..plain_replay(text(id)) });
    }
    let named_algorithm = of("AlgorithmClause").last().and_then(|&id| words(id).pop()).is_some_and(|a| a != "DEFAULT");
    let only_renames = clauses.iter().all(|&id| options_of(id) || renames(id) || begins(id, "ENABLE", &["KEYS"]) || begins(id, "DISABLE", &["KEYS"])) && single.is_none();
    let apart = clauses.iter().copied().chain(single).any(|id| !column(id) && APART.contains(&words(id)[0].as_str()) && words(id).get(1).is_some_and(|w| w == "PARTITION" || w == "TABLESPACE"));
    let old_copies = !named_algorithm && !only_renames && !apart;
    let read = |asks: Asks, neutral: bool| Read { table: table.clone(), text: plain.clone(), renames: renaming.clone(), unchecks, indexes: indexes.clone(), neutral, old_copies, asks: Some(asks) };
    // One on a partition has no clauses in the grammar for some.
    if clauses.is_empty() && single.is_none() || clauses.iter().copied().chain(single).any(|id| of_partition(id, PARTITION_ADMIN)) {
        return read(Asks::Unknown, false);
    }
    let algorithm = of("AlgorithmClause").last().and_then(|&id| words(id).pop()).unwrap_or_default();
    if algorithm == "COPY" {
        // Emptying a partition, giving up a tablespace, or a secondary engine's load copies none of the table.
        let gone = |id: u32| of_partition(id, &["TRUNCATE", "DISCARD"]) || ["DISCARD", "IMPORT"].iter().any(|w| begins(id, w, &["TABLESPACE"])) || words(id)[0].starts_with("SECONDARY_");
        return read(if clauses.iter().copied().chain(single).any(gone) { Asks::Unknown } else { Asks::Copy }, false);
    }
    let all = clauses.len();
    clauses.retain(|&id| !options_of(id));
    let own = clauses.len() < all || name.is_some_and(|name| tree.slice(name).starts_with('"'));
    clauses.retain(|&id| !renames(id));
    let last = single.map(text).unwrap_or_default();
    // A partitioning clause takes the others before it with no comma.
    let partitioning = single.is_some_and(|id| matches!(words(id)[0].as_str(), "PARTITION" | "REMOVE"));
    let with = |algorithm: &str, clauses: &[u32]| {
        let parts: Vec<String> = std::iter::once(format!("algorithm={algorithm}")).chain(clauses.iter().map(|&id| text(id))).collect();
        format!("alter table {copy} {}{}{last}", parts.join(", "), if last.is_empty() { "" } else if partitioning { " " } else { ", " })
    };
    let (engine, keyed) = table.as_deref().and_then(engine).map_or((None, false), |(engine, keyed)| (Some(engine), keyed));
    let innodb = engine == Some("InnoDB");
    // Keys enabled or disabled are answered as the file is replayed.
    let switches = |id: u32| begins(id, "ENABLE", &["KEYS"]) || begins(id, "DISABLE", &["KEYS"]);
    if single.is_none() && clauses.iter().all(|&id| switches(id)) {
        return read(Asks::Nothing, true);
    }
    // An enforced check added reads every row; one enforced anew reads them where it wasn't enforced
    // before, and does nothing where it was.
    let checks = clauses.iter().filter_map(|&id| check(id)).collect::<Vec<_>>();
    if checks.contains(&Check::Add(true)) {
        return read(Asks::Copy, false);
    }
    if checks.contains(&Check::Alter(true)) {
        return read(Asks::Unknown, false);
    }
    // A check dropped, or one added or altered and not enforced, which reads no row.
    let free_check = |id: u32| innodb && matches!(check(id), Some(Check::Drop | Check::Add(false) | Check::Alter(false)));
    if engine == Some("MyISAM") && (!checks.is_empty() || clauses.iter().any(|&id| begins(id, "DROP", &["CONSTRAINT"]))) {
        return read(Asks::Copy, false);
    }
    let named = |id: u32, name: &str| words(id).iter().any(|w| w.trim_matches(['`', '"']) == name);
    // An index or a constraint dropped, which InnoDB drops in place where the table has a primary key of
    // its own; without one, it may be the index InnoDB takes as the table's, which it copies the table
    // to drop, so MySQL is asked as it is beside other changes.
    let drops_index = |id: u32| begins(id, "DROP", &["CONSTRAINT", "INDEX", "KEY"]) && !named(id, "PRIMARY");
    let keys = |id: u32| begins(id, "DROP", &["FOREIGN"]) || innodb && (drops_index(id) && keyed || begins(id, "RENAME", &["INDEX", "KEY"]));
    // A table's comment or next `auto_increment`, which is its definition's.
    let table_options = |id: u32| {
        let mut options = of("TableOption").into_iter().filter(|&o| tree.node(o).start >= tree.node(id).start && tree.node(o).end <= tree.node(id).end).peekable();
        innodb && options.peek().is_some() && options.all(|o| words(o).iter().find(|w| *w != "FORCE").is_some_and(|w| w == "COMMENT" || w == "AUTO_INCREMENT"))
    };
    if single.is_none() && clauses.iter().all(|&id| keys(id) || free_check(id) || table_options(id)) {
        let (indexes, options) = (clauses.iter().any(|&id| keys(id)), clauses.iter().any(|&id| table_options(id)));
        return match (indexes, options) {
            (true, true) if clauses.iter().any(|&id| begins(id, "DROP", &["FOREIGN"])) => read(Asks::Unknown, false),
            (true, true) => match options_of_version(version) {
                Some(true) => read(Asks::Copy, false),
                Some(false) => read(Asks::Nothing, true),
                None => read(Asks::Unknown, false),
            },
            _ => read(Asks::Nothing, true),
        };
    }
    // Keys switched beside another change, which MySQL copies an InnoDB table for.
    if innodb && clauses.iter().any(|&id| switches(id)) {
        return read(Asks::Copy, false);
    }
    // The checks the copy names anew are left out of its try: none reads a row, nor keeps the rest from
    // being made instantly. An index's change or a foreign key dropped beside the rest has it made in
    // place, where a column MySQL stores rebuilds the table; and an index's change is tried in place on
    // a table whose engine isn't known, since InnoDB makes none instantly.
    let beside = clauses.iter().any(|&id| keys(id) || (innodb || engine.is_none()) && (drops_index(id) || begins(id, "RENAME", &["INDEX", "KEY"])));
    clauses.retain(|&id| !free_check(id));
    let drops_key = |id: u32| begins(id, "DROP", &["FOREIGN", "CONSTRAINT"]);
    let in_place = algorithm == "INPLACE" && clauses.iter().any(|&id| matches!(words(id)[0].as_str(), "ADD" | "DROP") && !drops_key(id));
    let adds = single.is_none() && clauses.iter().all(|&id| words(id)[0] == "ADD");
    let guessed = beside && !own && engine.is_none() && !clauses.iter().any(|&id| keys(id));
    // A change MySQL can't make instantly may still be one it makes in place, reading no row, as a
    // column made longer within its length's bytes: it is tried so too, where it names no algorithm or
    // lock of its own, and refused that, it copies the table as its instant try refused says.
    let assumed = !beside && !own;
    let beside = (beside || !own).then(|| clauses.iter().any(|&id| builds(id)));
    read(Asks::Try(Try { instant: with("instant", &clauses), in_place, own: (own || beside.is_some()).then(|| with("inplace", &clauses)), beside, guessed, assumed }), adds)
}

/// How an `alter table` the grammar doesn't read is tried, by its words alone.
#[derive(Debug, PartialEq, Eq)]
enum Text {
    /// It isn't: the last algorithm it names is `copy`.
    Copy,
    /// With `algorithm=instant` first, and whether it may name its own algorithm or lock.
    Try(String, bool),
}

/// What an `alter table` the grammar doesn't read asks, tried on `copy`; None where its words ask more
/// than a change of the table's own definition, or may not be the server's (an executable comment's, or
/// a string's or a name's end under the session's `sql_mode`), and for a table named in double quotes
/// that it doesn't copy.
fn read_text(statement: &str, copy: &str, options: syntax::mysql::Options) -> Option<Text> {
    let tokens = crate::sql::tokenize(statement, Dialect::Mysql);
    let words = words_of(&tokens);
    let other = words.windows(2).any(|w| PARTITION_ADMIN.contains(&w[0].as_str()) && w[1] == "PARTITION");
    let misread = !crate::sql::gates(statement, Dialect::Mysql).is_empty() || statement.contains('\\') && (!options.backslash_escapes || options.ansi_quotes && statement.contains('"'));
    if other || misread {
        return None;
    }
    let clause = |k: usize| words[k] == "ALGORITHM" && (k == 3 || words[k - 1] == ",");
    let named = (3..words.len()).rev().find(|&k| clause(k)).and_then(|k| words.get(if words.get(k + 1).is_some_and(|w| w == "=") { k + 2 } else { k + 1 }));
    if named.is_some_and(|algorithm| algorithm == "COPY") && !words.iter().any(|w| w == "PARTITION" || w == "TABLESPACE") {
        return Some(Text::Copy);
    }
    let name = tokens.get(2).filter(|name| !name.text.starts_with('"'))?;
    if renames_table(&words) {
        return None;
    }
    let (_, tried) = with_option(statement, "algorithm=instant")?;
    Some(Text::Try(format!("{}{copy}{}", &tried[..name.start], &tried[name.end..]), words.iter().any(|w| w == "ALGORITHM" || w == "LOCK")))
}

/// How the session reads a statement: its `sql_mode`, and the server's version, which says what of an
/// executable comment is read.
async fn mysql_reading(db: &mut Tries<'_>) -> Result<syntax::mysql::Options, Ended> {
    let rows = db.rows("select @@session.sql_mode as m, version() as v").await??;
    let Some(r) = rows.first() else { return Ok(syntax::mysql::Options::default()) };
    let mode = |name: &str| r.text("m").split(',').any(|m| m == name);
    let mut version = r.text("v").split(|c: char| !c.is_ascii_digit()).map(|n| n.parse().unwrap_or(0));
    let version = version.next().unwrap_or(0) * 10000 + version.next().unwrap_or(0) * 100 + version.next().unwrap_or(0);
    Ok(syntax::mysql::Options { backslash_escapes: !mode("NO_BACKSLASH_ESCAPES"), ansi_quotes: mode("ANSI_QUOTES"), version, ..Default::default() })
}

/// Whether an `alter table` enables the keys of a table that has disabled ones, which MySQL then rebuilds
/// from every row: with every key active it has nothing to do, and only MyISAM can disable one. Asked as
/// the statement is about to run, of the keys as they then are.
async fn rebuilds_keys(db: &mut Tries<'_>, table: &str, statement: &str, options: syntax::mysql::Options) -> Result<bool, Ended> {
    if switches_keys(statement, options) != Some(true) {
        return Ok(false);
    }
    // The table as the server resolves the name, by its own rules for a name's case; the name as
    // hex, which every `sql_mode` reads alike, compared by the column's own collation.
    let hex: String = table.bytes().map(|b| format!("{b:02x}")).collect();
    let rows = db.rows(&format!("select (select count(*) from information_schema.statistics s where s.table_schema = t.table_schema and s.table_name = t.table_name and s.comment = _utf8mb4'disabled') as d from information_schema.tables t where table_schema = database() and table_name = _utf8mb4 x'{hex}'")).await??;
    Ok(rows.first().is_some_and(|r| r.text("d") != "0"))
}

/// Whether an `alter table` enables keys or disables them, by the last of its clauses that does either,
/// which MySQL takes, as its grammar reads it. None where it does neither, or is not read.
fn switches_keys(statement: &str, options: syntax::mysql::Options) -> Option<bool> {
    let tree = syntax::mysql::parse_tree_with(statement, options);
    let keys = |id: &u32| match tree.leaves_of(*id).map(|leaf| tree.slice(leaf).to_ascii_uppercase()).collect::<Vec<_>>().as_slice() {
        [switch, keys] if keys == "KEYS" && (switch == "ENABLE" || switch == "DISABLE") && syntax::mysql::kind_name(tree.node(*id).kind) == "AlterTableSpec" => Some((tree.node(*id).start, switch == "ENABLE")),
        _ => None,
    };
    (0..tree.nodes.len() as u32).filter(|_| tree.errors.is_empty()).filter_map(|id| keys(&id)).max().map(|(_, enables)| enables)
}

/// What a deploy's own MySQL server says of a change to a table before the deploy makes it: the answer
/// turns on its version, its settings and the table itself, so no other server's holds for it.
pub(crate) enum Says {
    /// It lets writes through, or there is nothing to ask.
    Nothing,
    /// It blocks writes to these tables, which no `-- blocks writes:` line of its file names.
    Blocks(Vec<String>, Error),
    /// It couldn't be asked about this table.
    Unasked(String, Error),
    /// The connection that held the table back was lost as it was asked, so the change may be in place.
    MayHaveRun(Error),
}

/// Asks MySQL for a file's change to a table with `lock=none`, making none of it ([`ask`]). It isn't
/// asked about a table `there` doesn't list, which this deploy made, about an empty one, or about a
/// statement that names its lock, takes none, or reads its rows before it waits for the table.
pub(crate) async fn ask_server(db: &mut Db, sql: &str, there: &BTreeSet<String>) -> Says {
    let statements = crate::sql::split_statements(sql, Dialect::Mysql);
    let [one] = statements.as_slice() else { return Says::Nothing };
    let index = index_as_alter(&one.tokens);
    let alter = index.as_ref().unwrap_or(one);
    let Some((table, online)) = with_option(&alter.text, "lock=none") else { return Says::Nothing };
    let takes_none = words_of(&alter.tokens).windows(2).any(|w| match (w[0].as_str(), w[1].as_str()) {
        ("RENAME", next) => !matches!(next, "COLUMN" | "INDEX" | "KEY"),
        ("DISABLE" | "ENABLE", "KEYS") | ("DISCARD" | "IMPORT", "TABLESPACE") | ("ANALYZE" | "CHECK" | "EXCHANGE" | "OPTIMIZE" | "REPAIR", "PARTITION") => true,
        _ => false,
    });
    if takes_none || named_lock(&alter.text).is_some() || !there.contains(&table.to_lowercase()) {
        return Says::Nothing;
    }
    let parents = mysql_parents(std::slice::from_ref(alter), &[Hazard { table: table.clone(), what: String::new() }]);
    let blocked: Vec<String> = std::iter::once(table.clone()).chain(parents.into_iter().map(|w| w.hazard.table)).filter(|t| there.contains(&t.to_lowercase())).collect();
    let left = unsaid(sql, blocked.iter().map(|t| (t.as_str(), Table { name: t.to_lowercase(), ..Table::default() })).collect(), Dialect::Mysql);
    if left.is_empty() {
        return Says::Nothing;
    }
    // One the server skips could take the clause with it.
    if !crate::sql::gates(sql, Dialect::Mysql).is_empty() {
        return Says::Unasked(table, Error::new("it has a comment that only some servers run".into()));
    }
    match ask_beside(db, &alter.tokens[2].text, &online).await {
        Ok(Told::Lost(e)) => Says::Unasked(table, e),
        Ok(_) => Says::Nothing,
        Err(crate::db::Ran::Partly(e)) => Says::MayHaveRun(e),
        Err(ran) => match ran.into_error() {
            // The algorithm the file itself names, refused whatever its lock.
            e if online_refused(&e) && e.message.starts_with("ALGORITHM=") => Says::Nothing,
            e if online_refused(&e) => Says::Blocks(left.into_iter().collect(), e),
            // Refused for what the file itself gets wrong, which its own run says; but `create index` needs
            // less of a grant than the `alter table` asked for.
            e if crate::db::mysql_refused(&e) && !unanswered(&e) && e.code.as_deref() != Some("1142") => Says::Nothing,
            e => Says::Unasked(table, e),
        },
    }
}

/// Asks for `online` beside another connection that reads `table`, or nothing where it is empty.
async fn ask_beside(db: &mut Db, table: &str, online: &str) -> Result<Told, crate::db::Ran> {
    // Vitess (PlanetScale's MySQL), which alone has this setting, may send a session's statements over
    // any of its connections, so none could be told to stop.
    if db.rows("select @@ddl_strategy").await.is_ok() {
        return Ok(Told::Lost(Error::new("Vitess can't be asked".into())));
    }
    let ready = async {
        let Some(mut reader) = db.beside().await? else { return Ok(None) };
        reader.exec("set session lock_wait_timeout = 1").await?;
        reader.exec("start transaction").await?;
        if reader.rows(&format!("select 1 from {table} limit 1")).await?.is_empty() {
            reader.close().await;
            return Ok(None);
        }
        // Were it never stopped, it would give up here.
        db.exec("set session lock_wait_timeout = 1").await?;
        Ok(Some(reader))
    };
    let mut reader = match ready.await {
        Ok(Some(reader)) => reader,
        Ok(None) => return Ok(Told::Waited),
        Err(e) => return Ok(Told::Lost(e)),
    };
    let told = match db.rows(OLD_ALTER).await.map(|rows| takes(online, is_on(&rows))) {
        Ok(Some(takes)) => takes.map(|()| Told::Waited).map_err(|Refusal(e)| crate::db::Ran::Failed(e)),
        Ok(None) => ask(db, &mut reader, online).await,
        Err(e) => Ok(Told::Lost(e)),
    };
    let held = reader.rows("select 1").await.is_ok();
    reader.close().await;
    // Where it can't be set back, the connection is gone, which the file's own run says.
    let _ = crate::commands::reset_lock_wait(db).await;
    may_have_run(told, held)
}

/// What a change that was asked for came to, by whether its table was held to the end: one that ran
/// though it was held changed nothing, and one that wasn't may be in place unless MySQL refused it.
fn may_have_run(told: Result<Told, crate::db::Ran>, held: bool) -> Result<Told, crate::db::Ran> {
    use crate::db::Ran;
    match told {
        Ok(Told::Ran) if !held => Err(Ran::Partly(Error::new("The connection that held the table was lost as MySQL was asked about the change.".into()))),
        Err(ran) if !held => match ran.into_error() {
            e if crate::db::mysql_refused(&e) => Err(Ran::Failed(e)),
            e => Err(Ran::Partly(e)),
        },
        told => told,
    }
}

/// Whether MySQL refused an `alter table` for the algorithm or the lock it names.
fn online_refused(e: &Error) -> bool {
    e.code.as_deref().and_then(|code| code.parse().ok()).is_some_and(|n: u16| reylo_engine::server_errors::MYSQL_ONLINE_REFUSED.iter().any(|&(refused, _)| refused == n))
}

/// How many times [`Tries`] asks a statement that MySQL fails for the moment.
const ASKS: u32 = 8;

/// A MySQL shadow's session as the tries of a file's statements use it ([`mysql_watched`]): a statement
/// MySQL fails for the moment rather than for what it says ([`of_the_moment`]) is asked again, after a
/// wait that doubles, up to [`ASKS`] times. Another session's DDL anywhere on the server can fail one:
/// InnoDB fills its `information_schema` tables by opening every table it keeps ([`innodb_ids`]), so a
/// read of them can lose a deadlock to another session's DDL, or find the tablespace missing of a
/// FULLTEXT index another session drops meanwhile. MySQL's DDL is atomic, so a statement it fails
/// changed nothing, and what the tries read and change is the shadow's own: asking again gets the
/// statement's own answer, not the moment's.
///
/// What a statement gets is typed by who answered it ([`Asked`]): its result or MySQL's [`Refusal`],
/// which is all a try reads, or the end of the file's tries ([`Ended`]), which says whether the shadow
/// is still as the tries found it. Every try takes the outer result with `?`, so no fallback and no
/// verdict can meet an unanswered statement, and only a shadow as the tries found it runs anything
/// after them; a read is made only where its answer decides one. The file's own run takes the session
/// itself, as `deploy` runs it.
struct Tries<'a>(&'a mut Db);

/// MySQL's refusal of a try's statement for what it says: its own answer, which a try reads.
#[derive(Debug)]
struct Refusal(Error);

/// What a try's statement got from MySQL: once it answered with the session as the statement found
/// it, the statement's result or its refusal; else the end of the tries.
type Asked<T> = Result<Result<T, Refusal>, Ended>;

impl Tries<'_> {
    async fn rows(&mut self, sql: &str) -> Asked<Vec<crate::db::Row>> {
        self.asked(async |db: &mut Db| db.rows(sql).await.map_err(crate::db::Ran::Failed)).await
    }

    async fn exec(&mut self, sql: &str) -> Asked<()> {
        self.asked(async |db: &mut Db| db.exec(sql).await.map_err(crate::db::Ran::Failed)).await
    }

    async fn script(&mut self, sql: &str) -> Asked<()> {
        self.asked(async |db: &mut Db| db.script_ran(sql).await).await
    }

    /// Asks MySQL for a change to `table` that names an algorithm or a lock its file doesn't, without
    /// making it. Another connection reads the table meanwhile, whose metadata lock the change needs to
    /// start: MySQL refuses one it can't make so before it gets there, and one it can waits, where that
    /// connection cancels it. MySQL logs neither, so a replica isn't sent a clause it may refuse where
    /// this server takes it (one of another version, or with `old_alter_table` on), which would stop it.
    /// Two are still made, and logged: one that changes nothing, which MySQL makes without the lock, and
    /// one whose other connection is lost as it waits. Without that connection it isn't asked for, and
    /// the locks go unchecked.
    async fn ask(&mut self, table: &str, sql: &str) -> Asked<Told> {
        // A host's session is the only one it gives.
        if !matches!(self.0, Db::Mysql(_)) {
            return Ok(self.script(sql).await?.map(|()| Told::Ran));
        }
        if let Some(takes) = self.takes(sql).await? {
            return Ok(takes.map(|()| Told::Waited));
        }
        // A connection the server has no room for at the moment is asked for again too.
        let Some(mut reader) = self.asked(async |db: &mut Db| db.beside().await.map_err(crate::db::Ran::Failed)).await?? else {
            return Ok(self.script(sql).await?.map(|()| Told::Ran));
        };
        reader.exec("start transaction").await.map_err(Ended::Unchecked)?;
        reader.rows(&format!("select 1 from `{}` limit 1", table.replace('`', "``"))).await.map_err(Ended::Unchecked)?;
        // Were it never cancelled, it would give up here.
        self.exec("set session lock_wait_timeout = 2").await??;
        let told = self.asked(async |db: &mut Db| ask(db, &mut reader, sql).await).await;
        reader.close().await;
        let reset = self.exec("set session lock_wait_timeout = default").await;
        settled(told, reset)
    }

    /// [`takes`], as this server reads the statement and as this session has `old_alter_table`.
    async fn takes(&mut self, sql: &str) -> Result<Option<Result<(), Refusal>>, Ended> {
        // An executable comment is code or nothing by the server's version.
        let run = match crate::sql::gates(sql, Dialect::Mysql).is_empty() {
            true => None,
            false => Some(crate::sql::as_run(sql, mysql_reading(self).await?.version.into())),
        };
        let sql = run.as_deref().unwrap_or(sql);
        if takes(sql, false).is_none() {
            return Ok(None);
        }
        let old = is_on(&self.rows(OLD_ALTER).await??);
        Ok(takes(sql, old))
    }

    async fn asked<T>(&mut self, mut step: impl AsyncFnMut(&mut Db) -> Result<T, crate::db::Ran>) -> Asked<T> {
        use crate::db::Ran;
        let (mut asks, mut wait) = (1, std::time::Duration::from_millis(20));
        loop {
            let e = match step(&mut *self.0).await {
                Ok(answer) => return Ok(Ok(answer)),
                // The session isn't as the statement found it: never asked again.
                Err(Ran::Partly(e)) => return Err(Ended::Unknown(e)),
                Err(Ran::Waited(e) | Ran::Failed(e) | Ran::Broke(e, _)) => e,
            };
            if !unanswered(&e) {
                return Ok(Err(Refusal(e)));
            }
            if !of_the_moment(&e) || asks == ASKS {
                return Err(Ended::Unchecked(e));
            }
            self.0.sleep(wait).await.map_err(Ended::Unchecked)?;
            wait *= 2;
            asks += 1;
        }
    }
}

/// What came of a change asked for ([`Tries::ask`]) that MySQL can make so.
#[derive(Debug)]
enum Told {
    /// It waited for the table, and none of it ran.
    Waited,
    /// It ran: nothing held it back.
    Ran,
    /// It wasn't asked for, since the connection that would hold it back is gone.
    Lost(Error),
}

/// Runs `sql`, which `reader` cancels once it waits for the table `reader` holds.
async fn ask(db: &mut Db, reader: &mut Db, sql: &str) -> Result<Told, crate::db::Ran> {
    use crate::db::Ran;
    use std::sync::atomic::{AtomicBool, Ordering};
    // Asked again after a moment's failure, it is held back by the same read, or not asked for.
    if let Err(e) = reader.rows("select 1").await {
        return Ok(Told::Lost(e));
    }
    let id = db.rows("select connection_id() as id").await?.first().map_or(String::new(), |r| r.text("id").to_string());
    let over = AtomicBool::new(false);
    let asks = async {
        let ran = db.script_ran(sql).await;
        over.store(true, Ordering::Relaxed);
        ran
    };
    let cancels = async {
        let mut cancelled = false;
        while !over.load(Ordering::Relaxed) {
            let waits = reader.rows(&format!("select 1 from information_schema.processlist where id = {id} and state = 'Waiting for table metadata lock'")).await;
            if waits.is_ok_and(|rows| !rows.is_empty()) {
                // In parentheses, since ProxySQL takes a bare number for one of its own clients'.
                cancelled |= reader.exec(&format!("kill query ({id})")).await.is_ok();
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        // Its table is held from the read on, while the connection lasts.
        (cancelled, reader.rows("select 1").await.is_ok())
    };
    let (ran, (cancelled, held)) = tokio::join!(asks, cancels);
    match ran {
        Ok(()) => Ok(Told::Ran),
        // Only a wait for the table, seen and cancelled: another lock's, as a backup's, says nothing. A
        // proxy that answers the `kill` itself leaves the wait to run out.
        Err(Ran::Failed(e)) if held && cancelled && matches!(e.code.as_deref(), Some("1317" | "1205")) => Ok(Told::Waited),
        Err(e) => Err(e),
    }
}

/// Whether a session copies the table for a change that names no algorithm ([`is_on`]).
const OLD_ALTER: &str = "select cast(@@session.old_alter_table as char) as o";

fn is_on(rows: &[crate::db::Row]) -> bool {
    rows.first().is_some_and(|r| matches!(r.text("o"), "1" | "ON"))
}

/// Whether MySQL takes a change it can't be asked for: a partition dropped, which from 8.4 waits for the
/// table before MySQL reads the algorithm or the lock it names, and what maintains a partition, which
/// names either to no effect. None for every other. `old`: whether `old_alter_table` is on.
fn takes(sql: &str, old: bool) -> Option<Result<(), Refusal>> {
    let tokens = crate::sql::tokenize(sql, Dialect::Mysql);
    let words = words_of(&tokens);
    let begins = |k: usize| k == 3 || tokens.get(k - 1).is_some_and(|t| t.text == ",");
    let on = |verbs: &[&str]| (3..words.len().saturating_sub(1)).any(|k| begins(k) && verbs.contains(&words[k].as_str()) && words[k + 1] == "PARTITION");
    if on(&["ANALYZE", "CHECK", "OPTIMIZE", "REPAIR"]) {
        return Some(Ok(()));
    }
    if !on(&["DROP"]) {
        return None;
    }
    let named = |option: &str| named_option(sql, option).map(|(value, ..)| value).filter(|value| value != "DEFAULT");
    let copies = match named("ALGORITHM").as_deref() {
        Some("COPY") => true,
        None => old,
        // It is never made by changing the definition alone.
        Some("INSTANT") => return Some(Err(Refusal(Error { code: Some("1845".into()), ..Error::new("ALGORITHM=INSTANT is not supported for this operation. Try ALGORITHM=COPY/INPLACE.".into()) }))),
        Some(_) => false,
    };
    Some(match copies && named("LOCK").as_deref() == Some("NONE") {
        true => Err(Refusal(Error { code: Some("1846".into()), ..Error::new("LOCK=NONE is not supported. Reason: COPY algorithm requires a lock. Try LOCK=SHARED.".into()) })),
        false => Ok(()),
    })
}

/// What a change asked for came to, once the session was set back: a session that wasn't runs nothing
/// more, whatever the change came to, whose own failure is the one said.
fn settled(told: Asked<Told>, reset: Asked<()>) -> Asked<Told> {
    match (told, reset) {
        (Err(Ended::Unknown(e)), _) => Err(Ended::Unknown(e)),
        (Err(Ended::Unchecked(e)) | Ok(Err(Refusal(e)) | Ok(Told::Lost(e))), Err(_) | Ok(Err(_))) => Err(Ended::Unknown(e)),
        (Ok(_), Err(Ended::Unchecked(e) | Ended::Unknown(e)) | Ok(Err(Refusal(e)))) => Err(Ended::Unknown(e)),
        (Ok(Ok(Told::Lost(e))), Ok(Ok(()))) => Err(Ended::Unchecked(e)),
        (told, Ok(Ok(()))) => told,
    }
}

/// Whether MySQL failed a statement for its own state rather than for what the statement says: a
/// number it lists as the server's state ([`MYSQL_SERVER`](reylo_engine::server_errors::MYSQL_SERVER)),
/// as a lock waited for, a deadlock, a tablespace missing, or the statement stopped. A number it
/// doesn't list, as a newer server's, is the statement's answer, and so is an error with no number,
/// the client's own.
fn unanswered(e: &Error) -> bool {
    e.code.as_deref().and_then(|code| code.parse().ok()).is_some_and(|n: u16| reylo_engine::server_errors::MYSQL_SERVER.binary_search_by_key(&n, |&(n, _)| n).is_ok())
}

/// The numbers MySQL fails a statement with because it was stopped, on someone's word or by a limit:
/// a query or a session killed, the server shutting down or taken offline, a connection it aborts, the
/// time a statement may take (`max_execution_time`) or a session may idle. Asking again would start
/// what was stopped, or meet the limit again.
const STOPPED: &[u16] = &[1053, 1079, 1152, 1184, 1317, 3024, 3032, 3169, 3782, 4031];

/// Whether MySQL failed a statement for the moment, so that [`Tries`] asks it again: unanswered, and
/// not stopped.
fn of_the_moment(e: &Error) -> bool {
    unanswered(e) && !e.code.as_deref().and_then(|code| code.parse().ok()).is_some_and(|n: u16| STOPPED.contains(&n))
}

/// The last `lock` clause an `alter table` names itself, uppercase, and where its value is written.
fn named_lock(statement: &str) -> Option<(String, usize, usize)> {
    named_option(statement, "LOCK")
}

/// The last clause of `option` (`LOCK`, `ALGORITHM`) an `alter table` names itself, as [`named_lock`]
/// gives it.
fn named_option(statement: &str, option: &str) -> Option<(String, usize, usize)> {
    let tokens = crate::sql::tokenize(statement, Dialect::Mysql);
    let mut depth = 0;
    let mut found = None;
    for (k, t) in tokens.iter().enumerate() {
        match t.text.as_str() {
            "(" => depth += 1,
            ")" => depth -= 1,
            _ => {}
        }
        if depth == 0 && k > 2 && t.upper() == option && (k == 3 || tokens[k - 1].text == ",") {
            let at = if tokens.get(k + 1).is_some_and(|n| n.text == "=") { k + 2 } else { k + 1 };
            if let Some(value) = tokens.get(at) {
                // MySQL takes the value as a name, quoted or not.
                found = Some((unquoted(value).to_ascii_uppercase(), value.start, value.end));
            }
        }
    }
    found
}

/// `made`, the tables MySQL files so far made, each name unquoted and in lowercase, as the statements
/// of `sql` leave it, `there` being the tables before it ran: with each table one makes, under the name
/// one gives it after, and without a name one gives to a table there before, which may have rows.
fn mysql_make_tables(sql: &str, there: &BTreeSet<String>, made: &mut BTreeSet<String>) {
    for statement in crate::sql::split_statements(sql, Dialect::Mysql) {
        let t = &statement.tokens;
        let words = words_of(t);
        match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            // One `if not exists` makes nothing where the table is there, which may have rows.
            ["CREATE", "TABLE", "IF", "NOT", "EXISTS", _, ..] => {
                made.extend(Some(unquoted(&t[5]).to_lowercase()).filter(|table| !there.contains(table)));
            }
            ["CREATE", "TABLE", _, ..] => {
                made.insert(unquoted(&t[2]).to_lowercase());
            }
            ["ALTER" | "RENAME", "TABLE" | "TABLES", ..] => {
                // A new name follows `to`, `as`, `=` or `rename` alone.
                let follows = |k: usize| match words[k].as_str() {
                    "TO" => words[0] == "RENAME" || words[k - 1] == "RENAME",
                    "RENAME" => k > 1 && renames_table(&words[k..(k + 2).min(words.len())]) && !matches!(words.get(k + 1).map(String::as_str), Some("TO" | "AS" | "=")),
                    "AS" | "=" => words[k - 1] == "RENAME",
                    _ => false,
                };
                for k in (2..t.len()).filter(|&k| follows(k)) {
                    if let Some(name) = t.get(k + 1) {
                        let (name, was) = (unquoted(name).to_lowercase(), unquoted(&t[if words[0] == "RENAME" { k - 1 } else { 2 }]).to_lowercase());
                        // Its old name stays, by which the file's own locks name it.
                        if made.contains(&was) {
                            made.insert(name);
                        } else {
                            made.remove(&name);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// A MySQL name token as MySQL reads it: a quoted one without its quotes, a doubled quote in it read
/// as one. A name in double quotes is one under `ANSI_QUOTES`, and elsewhere a string, which MySQL
/// refuses where a name is due.
fn unquoted(name: &crate::sql::Token) -> String {
    unquote(&name.text)
}

/// [`unquoted`], of a name's text.
fn unquote(name: &str) -> String {
    ['`', '"'].iter().find_map(|&q| Some(name.strip_prefix(q)?.strip_suffix(q)?.replace(&format!("{q}{q}"), &q.to_string()))).unwrap_or_else(|| name.to_string())
}

/// The base tables of a MySQL database, each name in lowercase.
async fn mysql_tables(db: &mut Tries<'_>) -> Result<BTreeSet<String>, Ended> {
    Ok(db.rows("select table_name as t from information_schema.tables where table_schema = database() and table_type = 'BASE TABLE'").await??.iter().map(|r| r.text("t").to_lowercase()).collect())
}

/// What a MySQL `alter table` that blocks writes does to `table`, as a sentence's predicate; under
/// `lock tables` (`reads`), it blocks reads as well.
fn mysql_hazard(statement: &str, table: &str, reads: bool) -> String {
    let blocks = if reads { "reads and writes" } else { "writes" };
    let lower = statement.to_ascii_lowercase();
    if let Some(at) = lower.find("reorganize partition ") {
        let names = statement[at + "reorganize partition ".len()..].split(" into ").next().unwrap_or_default().trim();
        return format!("reorganizes {table}'s partitions {names}, copying their rows while it blocks {blocks} to it");
    }
    if lower.contains(" partition by ") || lower.contains(" remove partitioning") {
        return format!("partitions {table} anew, copying every row while it blocks {blocks} to it");
    }
    if lower.contains(" modify column ") || lower.contains(" change column ") || lower.contains(" convert to ") {
        return format!("rewrites {table}, copying every row while it blocks {blocks} to it");
    }
    format!("blocks {blocks} to {table} while it reads every row")
}

/// The table a MySQL `alter table` alters, unquoted.
fn altered(statement: &str) -> Option<String> {
    with_option(statement, "").map(|(table, _)| table)
}

/// A MySQL `alter table` with `option` (`lock=none`) among its clauses, and the table it alters,
/// unquoted: the option goes first, and before a partitioning clause with no comma, as MySQL's
/// grammar has it.
fn with_option(statement: &str, option: &str) -> Option<(String, String)> {
    let tokens = crate::sql::tokenize(statement, Dialect::Mysql);
    let (name, next) = match tokens.as_slice() {
        [alter, table, name, next, ..] if alter.upper() == "ALTER" && table.upper() == "TABLE" => (name, next),
        _ => return None,
    };
    // A qualified name (`app.users`) is refused by the shadow check before it runs.
    if next.text == "." {
        return None;
    }
    let table = unquoted(name);
    let options = matches!(next.upper().as_str(), "PARTITION" | "REMOVE");
    Some((table, format!("{}{option}{} {}", &statement[..next.start], if options { "" } else { "," }, &statement[next.start..])))
}

/// The check constraints that prove a column holds no null: (table, column) to (name, validated).
async fn not_null_proofs(db: &mut Db) -> Result<BTreeMap<(String, String), (String, bool)>, Error> {
    static PROOF: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"^CHECK \(\(?("(?:[^"]|"")+"|[a-z_][a-z0-9_$]*) IS (?:NOT NULL|DISTINCT FROM NULL)\)?\)(?: NOT VALID)?$"#).expect("a valid pattern"));
    let rows = db.rows("select conrelid::regclass::text as t, conname as name, convalidated as valid, pg_get_constraintdef(oid) as def from pg_constraint where contype = 'c'").await?;
    let mut out = BTreeMap::new();
    for r in rows {
        if let Some(c) = PROOF.captures(r.text("def")) {
            let column = c[1].trim_matches('"').replace("\"\"", "\"");
            out.insert((r.text("t").to_string(), column), (r.text("name").to_string(), r.flag("valid")));
        }
    }
    Ok(out)
}

/// A relation's storage, as `pg_class` records it.
struct Stored {
    oid: String,
    /// The partitioned table it is part of, by its oid, else its own.
    root: String,
    file: String,
    /// `r`, `m` or `p` for a table, `i` for an index.
    kind: String,
    /// An index's table; a table's own name.
    table: String,
    /// Its schema and its name, unquoted.
    schema: String,
    name: String,
}

/// The tables there before a file runs, as its statements name them: with a schema or without,
/// whichever the database prints, and as the file renames one, moves it or sets another search_path.
/// Each answers to every name it has had, so a name may mean one ([`Places::table`]) where the file
/// made another under it: enough to say a lock, whose note is never lost to a doubt. What takes a
/// note away (a truncate, a validation) needs the name to mean it alone ([`Places::surely`]).
struct Places {
    /// Each table's own name in the database, and its schemas and names as the server stores them,
    /// the one it has now last, which is empty once it is dropped.
    tables: Vec<(String, Vec<(String, String)>)>,
    /// The names tables the file makes have, or may: one it renames where the name it had was in doubt.
    made: BTreeSet<String>,
    /// The schemas a name without one is looked for in, in order, and those the session had.
    path: Vec<String>,
    base: Vec<String>,
}

impl Places {
    /// The tables of `before`, under the search_path `db` has.
    async fn read(db: &mut Db, before: &BTreeMap<String, Stored>) -> Result<Places, Error> {
        let rows = db.rows("select format('%s', array_to_json(current_schemas(false))) as path").await?;
        let path: Vec<String> = rows.first().and_then(|r| serde_json::from_str(r.text("path")).ok()).unwrap_or_default();
        let tables = before.iter().filter(|(_, s)| s.kind != "i").map(|(table, s)| (table.clone(), vec![(s.schema.clone(), s.name.clone())])).collect();
        Ok(Places { tables, made: BTreeSet::new(), base: path.clone(), path })
    }

    /// The schemas `r` may mean, in order: its own, or the path's.
    fn schemas<'a>(&'a self, r: &'a RangeVar) -> &'a [String] {
        if r.schemaname.is_empty() { &self.path } else { std::slice::from_ref(&r.schemaname) }
    }

    /// The one that has the name `r` gives now, by its schema or the path's order.
    fn now(&self, r: &RangeVar) -> Option<usize> {
        self.schemas(r).iter().find_map(|s| self.tables.iter().position(|(_, names)| names.last().is_some_and(|(schema, name)| schema == s && *name == r.relname)))
    }

    /// The one `r` may name: the one that has the name now, else one that had it, else one of that
    /// name in a schema the path doesn't have.
    fn find(&self, r: &RangeVar) -> Option<usize> {
        let had = |is: &dyn Fn(&String) -> bool| self.tables.iter().position(|(_, names)| names.iter().any(|(schema, name)| is(schema) && *name == r.relname));
        self.now(r).or_else(|| self.schemas(r).iter().find_map(|s| had(&|schema| schema == s))).or_else(|| had(&|_| r.schemaname.is_empty()))
    }

    /// The database's own name for the table `r` may name.
    fn table(&self, r: &RangeVar) -> Option<String> {
        self.find(r).map(|k| self.tables[k].0.clone())
    }

    /// The same where `r` can name no other: the table has the name now, and the file makes none of it.
    fn surely(&self, r: &RangeVar) -> Option<String> {
        self.now(r).filter(|_| !self.made.contains(&r.relname)).map(|k| self.tables[k].0.clone())
    }

    /// Takes the name, the schema or the search_path a statement gives, and the name of a table it makes.
    fn follow(&mut self, statement: &N) {
        if let Some(path) = crate::diff::postgres::path_set(statement, &self.base) {
            self.path = path;
            return;
        }
        let table = |kind: i32| is(kind, ObjectType::ObjectTable) || is(kind, ObjectType::ObjectMatview);
        let (relation, schema, name) = match statement {
            N::RenameStmt(r) if is(r.rename_type, ObjectType::ObjectSchema) => {
                for (_, names) in &mut self.tables {
                    if let Some((_, name)) = names.last().filter(|(schema, _)| *schema == r.subname).cloned() {
                        names.push((r.newname.clone(), name));
                    }
                }
                return;
            }
            N::DropStmt(d) if table(d.remove_type) => {
                for object in &d.objects {
                    let Some(N::List(parts)) = &object.node else { continue };
                    let mut parts = parts.items.iter().rev().filter_map(|p| match &p.node {
                        Some(N::String(s)) => Some(s.sval.clone()),
                        _ => None,
                    });
                    let r = RangeVar { relname: parts.next().unwrap_or_default(), schemaname: parts.next().unwrap_or_default(), ..Default::default() };
                    if let Some(k) = self.now(&r).filter(|_| self.surely(&r).is_some()) {
                        self.tables[k].1.push(Default::default());
                    }
                }
                return;
            }
            N::RenameStmt(r) if table(r.rename_type) => (&r.relation, None, Some(&r.newname)),
            N::AlterObjectSchemaStmt(o) if table(o.object_type) => (&o.relation, Some(&o.newschema), None),
            N::CreateStmt(c) => return self.made.extend(c.relation.as_ref().map(|r| r.relname.clone())),
            N::CreateTableAsStmt(c) => return self.made.extend(c.into.iter().filter_map(|i| i.rel.as_ref()).map(|r| r.relname.clone())),
            N::SelectStmt(s) => return self.made.extend(s.into_clause.iter().filter_map(|i| i.rel.as_ref()).map(|r| r.relname.clone())),
            _ => return,
        };
        let Some(r) = relation else { return };
        if self.surely(r).is_none() {
            self.made.insert(name.unwrap_or(&r.relname).clone());
        }
        let Some(k) = self.find(r) else { return };
        let names = &mut self.tables[k].1;
        if let Some((had, was)) = names.last().cloned() {
            names.push((schema.cloned().unwrap_or(had), name.cloned().unwrap_or(was)));
        }
    }
}

/// The storage of each table, materialized view, partitioned table and index of those, by the name
/// the database gives it. A table copied (a type change that rewrites it, a volatile default,
/// `vacuum full`) gets new storage, and so does an index built again (a type or collation change of
/// a column it covers, which may leave the table's own storage as it was); a partitioned table has
/// none, and is here so that a statement that names it is read as naming a table.
async fn storage(db: &mut Db) -> Result<BTreeMap<String, Stored>, Error> {
    let rows = db
        .rows(
            r"select c.oid::regclass::text as t, c.oid::text as oid, coalesce(pg_partition_root(c.oid)::oid, c.oid)::text as root, c.relfilenode::text as file, c.relkind::text as kind,
              n.nspname as schema, c.relname as name,
              coalesce((select x.indrelid::regclass::text from pg_index x where x.indexrelid = c.oid), c.oid::regclass::text) as owner
            from pg_class c join pg_namespace n on n.oid = c.relnamespace
            where c.relkind in ('r', 'm', 'p', 'i') and n.nspname not in ('pg_catalog', 'information_schema') and n.nspname not like 'pg\_%'",
        )
        .await?;
    Ok(rows.iter().map(|r| (r.text("t").to_string(), Stored { oid: r.text("oid").to_string(), root: r.text("root").to_string(), file: r.text("file").to_string(), kind: r.text("kind").to_string(), table: r.text("owner").to_string(), schema: r.text("schema").to_string(), name: r.text("name").to_string() })).collect())
}

/// What the statements of a file ahead of each block that reads for a sequence's move change, as
/// Postgres's parse names them: the columns whose default they set or drop (table and column), the
/// indexes they drop and make, and the sequences they give an owner. One for each such block, in
/// the file's order; none where the file doesn't parse.
#[derive(Clone, Default)]
struct Ahead {
    defaults: BTreeSet<(String, String)>,
    /// Of those, the ones set to `nextval` of a sequence: table, column and the sequence's name.
    fed: BTreeSet<(String, String, String)>,
    indexes: BTreeSet<String>,
    /// The constraints dropped, table (as written, and as the catalog named it before the file ran,
    /// through any rename ahead) and name: a key takes its index with it, and a partitioned table's key its
    /// partitions' too, which the catalog names before the file runs.
    keys: Vec<(Vec<String>, String)>,
    owned: BTreeSet<String>,
}

/// The sequence a default expression calls `nextval` of, by its name as Postgres reads the text.
fn nextval_of(node: &syntax::postgres::protobuf::Node) -> Option<String> {
    let N::FuncCall(f) = node.node.as_ref()? else { return None };
    let Some(N::String(name)) = f.funcname.last().and_then(|n| n.node.as_ref()) else { return None };
    if name.sval != "nextval" {
        return None;
    }
    let mut arg = f.args.first()?;
    while let Some(N::TypeCast(t)) = &arg.node {
        arg = t.arg.as_deref()?;
    }
    let Some(N::AConst(c)) = &arg.node else { return None };
    let Some(syntax::postgres::protobuf::a_const::Val::Sval(text)) = &c.val else { return None };
    // The last part of the name: after the last dot outside quotes.
    let mut quoted = false;
    let mut from = 0;
    for (k, c) in text.sval.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '.' if !quoted => from = k + 1,
            _ => {}
        }
    }
    let last = &text.sval[from..];
    Some(match last.strip_prefix('"').and_then(|l| l.strip_suffix('"')) {
        Some(quoted) => quoted.replace("\"\"", "\""),
        None => last.to_ascii_lowercase(),
    })
}

fn ahead_of_reads(sql: &str) -> Vec<Ahead> {
    let mut out = Vec::new();
    syntax::postgres::on_deep_stack(|| {
        let Ok(result) = syntax::postgres::parse(sql, 0) else { return };
        let mut now = Ahead::default();
        // Each table the file renames, by its name now, and the name the catalog had before it ran.
        let mut was: BTreeMap<String, String> = BTreeMap::new();
        for raw in &result.protobuf.stmts {
            match raw.stmt.as_ref().and_then(|s| s.node.as_ref()) {
                Some(N::RenameStmt(r)) if is(r.rename_type, syntax::postgres::protobuf::ObjectType::ObjectTable) => {
                    if let Some(old) = r.relation.as_ref().map(|t| t.relname.clone()) {
                        let first = was.remove(&old).unwrap_or(old);
                        was.insert(r.newname.clone(), first);
                    }
                }
                Some(N::AlterTableStmt(a)) => {
                    let Some(table) = a.relation.as_ref().map(|r| r.relname.clone()) else { continue };
                    for cmd in &a.cmds {
                        if let Some(N::AlterTableCmd(cmd)) = &cmd.node {
                            if is(cmd.subtype, At::AtColumnDefault) || is(cmd.subtype, At::AtDropColumn) {
                                now.defaults.insert((table.clone(), cmd.name.clone()));
                                if let Some(sequence) = cmd.def.as_deref().and_then(nextval_of) {
                                    now.fed.insert((table.clone(), cmd.name.clone(), sequence));
                                }
                            } else if is(cmd.subtype, At::AtDropConstraint) {
                                // Under its name as written too: a rename of a table of that name
                                // in another schema mustn't hide the key it drops.
                                now.keys.push((was.get(&table).cloned().into_iter().chain([table.clone()]).collect(), cmd.name.clone()));
                            }
                        }
                    }
                }
                Some(N::DropStmt(d)) if is(d.remove_type, syntax::postgres::protobuf::ObjectType::ObjectIndex) => {
                    for object in &d.objects {
                        if let Some(N::List(l)) = &object.node {
                            if let Some(N::String(name)) = l.items.last().and_then(|n| n.node.as_ref()) {
                                now.indexes.insert(name.sval.clone());
                            }
                        }
                    }
                }
                Some(N::IndexStmt(i)) => {
                    now.indexes.insert(i.idxname.clone());
                }
                Some(N::AlterSeqStmt(q)) if q.options.iter().any(|o| matches!(&o.node, Some(N::DefElem(d)) if d.defname == "owned_by")) => {
                    now.owned.extend(q.sequence.as_ref().map(|r| r.relname.clone()));
                }
                Some(N::DoStmt(_)) => {
                    let (at, len) = (raw.stmt_location.max(0) as usize, raw.stmt_len.max(0) as usize);
                    let text = sql.get(at..if len == 0 { sql.len() } else { at + len }).unwrap_or_default();
                    if text.contains("set_config('reylo.sequence_goal', goal::text") {
                        out.push(now.clone());
                    }
                }
                _ => {}
            }
        }
    });
    out
}

/// Runs `m` as `deploy` runs it, saying each lock it holds on a table that was there before it ran
/// while it reads every row: the parse tree for a scan (a validated constraint, an index built
/// without `concurrently`, a `set not null` no validated check proves, a validation after an
/// earlier statement of the file took a lock that blocks writes, which it holds until the file
/// commits), the storage of tables and their indexes for a copy or a rebuild, and Postgres's own
/// account of the run ([`observed`](crate::observed)) for what no statement written out says. On MySQL, as the
/// server answers ([`mysql_watched`]). SQLite and SQL Server run the file and say nothing, and so does
/// Aurora DSQL, which takes no lock that blocks a write and runs each statement in a transaction of
/// its own.
async fn run_watched(db: &mut Db, m: &Migration) -> Result<Watched, Error> {
    if db.dialect() == Dialect::Mysql {
        return mysql_watched(db, m).await;
    }
    if db.dialect() != Dialect::Postgres || db.is_dsql() {
        run(db, m).await?;
        return Ok(Watched::default());
    }
    let before = storage(db).await?;
    let proofs = not_null_proofs(db).await?;
    // The database's own name for a table is what the hazard gives.
    let mut places = Places::read(db, &before).await?;
    let mut hazards: Vec<Hazard> = Vec::new();
    let mut truncated: BTreeSet<String> = BTreeSet::new();
    // Each table truncated, with the line of the file the truncate starts on: a read after it
    // reads no row.
    let mut truncated_at: Vec<(String, usize)> = Vec::new();
    let mut validated: BTreeSet<(String, String)> = BTreeSet::new();
    // The tables an earlier statement of the file locked against writes, until it commits.
    let mut locked: BTreeSet<String> = BTreeSet::new();
    // The indexes the file makes by name, which may be ones it dropped first, and those it builds
    // again concurrently, which blocks no writes; and the tables whose every index it so rebuilds.
    let mut made: BTreeSet<String> = BTreeSet::new();
    let mut reindexed: BTreeSet<String> = BTreeSet::new();
    // The columns an earlier statement of the file made not null, by table; the indexes it renamed,
    // each new name to the one before, and the key columns of those it made; and each primary key
    // added over an index, as (table, the index as the catalog names it before the file runs, or
    // its columns where the file makes it, the columns then made not null, the checks then
    // validated), whose key columns no not null or validated check holds it checks every row of.
    let mut nulled: BTreeSet<(String, String)> = BTreeSet::new();
    // The constraints an earlier statement of the file dropped, which prove nothing after.
    let mut dropped: BTreeSet<(String, String)> = BTreeSet::new();
    // What the file does to index names, in order, read against the catalog once it is parsed.
    enum Named {
        /// An index it makes: its table (as the catalog names it, or as written where the file makes
        /// it), its name, its key columns.
        Made(String, String, Vec<String>),
        /// One it renames: as written, its name as stored, and the name it takes.
        Renamed(String, String, String),
        /// A primary key added over one: its table as the catalog names it, the index's name, and
        /// the columns then made not null, the checks then validated and the constraints then
        /// dropped.
        Keyed(String, String, BTreeSet<String>, BTreeSet<(String, String)>, BTreeSet<(String, String)>),
    }
    let mut named_events: Vec<Named> = Vec::new();
    // What reads every row with writes blocked but that `migrate new` writes without asking.
    let mut told: Vec<Hazard> = Vec::new();
    let mut tell = |table: &str, what: String| {
        let hazard = Hazard { table: table.to_string(), what };
        if !told.contains(&hazard) {
            told.push(hazard);
        }
    };
    // What may read every row so, said rather than refused: (table, what).
    let mut unknown: Vec<Hazard> = Vec::new();
    let mut warn = |table: &str, what: String| {
        let hazard = Hazard { table: table.to_string(), what };
        if !unknown.contains(&hazard) {
            unknown.push(hazard);
        }
    };
    // The tables given a partition, in the file's order: the parent as the catalog names it (or as
    // written where the file makes it), the partition as the catalog names it where it was there
    // before, whether it is made as one (which locks the parent too) rather than attached, and
    // whether it is the default. A default partition, there before or attached earlier in the file,
    // is read for rows of the new one's bound.
    let mut partitioned: Vec<(String, Option<String>, bool, bool)> = Vec::new();
    // The columns given a new type, which keep their checks and foreign keys, and those given a new
    // expression: (table, column).
    let mut retyped: Vec<(String, String)> = Vec::new();
    let mut expressed: Vec<(String, String)> = Vec::new();
    // The named not nulls the file adds unproven, and the columns it gives an identity: one an
    // identity needs is read as `set not null`'s is, and refused alike; another is said.
    let mut named_unproven: Vec<(String, String)> = Vec::new();
    let mut identified: BTreeSet<(String, String)> = BTreeSet::new();
    let mut add = |table: &str, what: String| {
        let hazard = Hazard { table: table.to_string(), what };
        if !hazards.contains(&hazard) {
            hazards.push(hazard);
        }
    };
    // An index made on a partitioned table `only` holds nothing until its partitions' are attached.
    let alone = |table: &str, r: &RangeVar| !r.inh && before.get(table).is_some_and(|b| b.kind == "p");
    // Its tree is read and dropped a level at a time.
    syntax::postgres::on_deep_stack(|| {
        if let Ok(result) = syntax::postgres::parse(&m.sql, 0) {
        for raw in &result.protobuf.stmts {
            match raw.stmt.as_ref().and_then(|s| s.node.as_ref()) {
                Some(N::AlterTableStmt(a)) => {
                    // A table attached as a partition is read whether its parent was there before or
                    // is made in the file.
                    for cmd in &a.cmds {
                        let Some(N::AlterTableCmd(cmd)) = &cmd.node else { continue };
                        if !is(cmd.subtype, At::AtAttachPartition) {
                            continue;
                        }
                        let Some(N::PartitionCmd(pc)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) else { continue };
                        let Some(part) = pc.name.as_ref() else { continue };
                        let parent = a.relation.as_ref().map(|r| places.table(r).unwrap_or_else(|| named(r))).unwrap_or_default();
                        partitioned.push((parent, places.table(part), false, pc.bound.as_ref().is_some_and(|b| b.is_default)));
                    }
                    let Some(table) = a.relation.as_ref().and_then(|r| places.table(r)) else { continue };
                    let sure = a.relation.as_ref().and_then(|r| places.surely(r)).is_some();
                    let mut locks = false;
                    // Postgres runs a statement's drops before its other changes and its validations
                    // after them, in whatever order it writes them.
                    let proving = validated.clone();
                    // A validation beside another change runs under the lock that one takes.
                    let beside = a.cmds.iter().any(|c| matches!(&c.node, Some(N::AlterTableCmd(c)) if !is(c.subtype, At::AtValidateConstraint)));
                    for cmd in &a.cmds {
                        if let Some(N::AlterTableCmd(cmd)) = &cmd.node {
                            if is(cmd.subtype, At::AtDropConstraint) {
                                dropped.insert((table.clone(), cmd.name.clone()));
                            }
                        }
                    }
                    for cmd in &a.cmds {
                        let Some(N::AlterTableCmd(cmd)) = &cmd.node else { continue };
                        let Ok(kind) = At::try_from(cmd.subtype) else { continue };
                        if kind != At::AtValidateConstraint {
                            locks = true;
                        }
                        // Every kind of change is named here, so that one Postgres adds fails to
                        // compile until it is said whether it reads every row under its lock. A
                        // rewrite, and an index built again, are read off the storage after the file.
                        match kind {
                            At::AtValidateConstraint => {
                                // A validation alone blocks no writes, but under a lock the file
                                // already holds it reads every row with writes blocked.
                                if locked.contains(&table) {
                                    add(&table, format!("checks every row of {table} while an earlier statement's lock blocks writes to it"));
                                } else if beside {
                                    add(&table, format!("checks every row of {table} while it blocks reads and writes to it"));
                                }
                                if sure {
                                    validated.insert((table.clone(), cmd.name.clone()));
                                }
                            }
                            At::AtAddConstraint => {
                                let Some(N::Constraint(c)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) else { continue };
                                if is(c.contype, ConstrType::ConstrCheck) && !c.skip_validation {
                                    add(&table, format!("checks every row of {table} while it blocks reads and writes to it"));
                                } else if is(c.contype, ConstrType::ConstrForeign) && !c.skip_validation {
                                    add(&table, format!("checks every row of {table} while it blocks writes to it"));
                                } else if is(c.contype, ConstrType::ConstrNotnull) && !c.skip_validation {
                                    // A not null of its own name reads every row, unless the column
                                    // is already proven not null.
                                    let column = match c.keys.as_slice() {
                                        [k] => match &k.node {
                                            Some(N::String(s)) => s.sval.clone(),
                                            _ => continue,
                                        },
                                        _ => continue,
                                    };
                                    let proven = nulled.contains(&(table.clone(), column.clone())) || proofs.get(&(table.clone(), column.clone())).is_some_and(|(name, valid)| !dropped.contains(&(table.clone(), name.clone())) && (*valid || proving.contains(&(table.clone(), name.clone()))));
                                    if sure {
                                        nulled.insert((table.clone(), column.clone()));
                                    }
                                    if !proven {
                                        named_unproven.push((table.clone(), column));
                                    }
                                } else if (is(c.contype, ConstrType::ConstrUnique) || is(c.contype, ConstrType::ConstrPrimary) || is(c.contype, ConstrType::ConstrExclusion)) && c.indexname.is_empty() {
                                    if !a.relation.as_ref().is_some_and(|r| alone(&table, r)) {
                                        add(&table, format!("builds an index on {table} while it blocks reads and writes to it"));
                                    }
                                } else if !c.indexname.is_empty() {
                                    // The index takes the constraint's name.
                                    made.insert(c.conname.clone());
                                    if is(c.contype, ConstrType::ConstrPrimary) {
                                        let set = nulled.iter().filter(|(t, _)| *t == table).map(|(_, column)| column.clone()).collect();
                                        named_events.push(Named::Keyed(table.clone(), c.indexname.clone(), set, validated.clone(), dropped.clone()));
                                    }
                                }
                            }
                            At::AtDropConstraint => {}
                            At::AtAddIdentity => {
                                identified.insert((table.clone(), cmd.name.clone()));
                            }
                            At::AtDropNotNull => {
                                nulled.remove(&(table.clone(), cmd.name.clone()));
                            }
                            At::AtSetNotNull => {
                                if sure {
                                    nulled.insert((table.clone(), cmd.name.clone()));
                                }
                                let proven = proofs.get(&(table.clone(), cmd.name.clone())).is_some_and(|(name, valid)| !dropped.contains(&(table.clone(), name.clone())) && (*valid || proving.contains(&(table.clone(), name.clone()))));
                                if !proven {
                                    add(&table, format!("checks every row of {table} for a null in {} while it blocks reads and writes to it", quote_ident(&cmd.name)));
                                }
                            }
                            // A column added with a constraint of its own is checked against every row: a
                            // foreign key only where the column has a default to check, and a not null
                            // only on a virtual column, which no default fills.
                            At::AtAddColumn => {
                                let Some(N::ColumnDef(def)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) else { continue };
                                let constraints: Vec<&syntax::postgres::protobuf::Constraint> = def.constraints.iter().filter_map(|c| match &c.node {
                                    Some(N::Constraint(c)) => Some(c.as_ref()),
                                    _ => None,
                                }).collect();
                                let of = |kind: ConstrType| constraints.iter().any(|c| is(c.contype, kind));
                                let defaulted = def.raw_default.is_some() || of(ConstrType::ConstrDefault);
                                let virtual_column = constraints.iter().any(|c| is(c.contype, ConstrType::ConstrGenerated) && c.generated_kind == "v");
                                let reads = constraints.iter().any(|c| {
                                    !c.skip_validation
                                        && ([ConstrType::ConstrUnique, ConstrType::ConstrPrimary, ConstrType::ConstrExclusion].into_iter().any(|k| is(c.contype, k))
                                            || (is(c.contype, ConstrType::ConstrCheck) && !of(ConstrType::ConstrAttrNotEnforced))
                                            || (is(c.contype, ConstrType::ConstrForeign) && defaulted && !of(ConstrType::ConstrAttrNotEnforced))
                                            || (is(c.contype, ConstrType::ConstrNotnull) && virtual_column))
                                });
                                if reads {
                                    tell(&table, format!("checks every row of {table} against column {}'s constraints while it blocks reads and writes to it", quote_ident(&def.colname)));
                                }
                            }
                            // A foreign key made enforced again checks every row; a not null made
                            // inheritable checks every child's.
                            At::AtAlterConstraint => {
                                if let Some(N::AtalterConstraint(c)) = cmd.def.as_ref().and_then(|d| d.node.as_ref()) {
                                    if c.alter_enforceability && c.is_enforced {
                                        warn(&table, format!("may check every row of {table} against {} while it blocks reads and writes to it", quote_ident(&c.conname)));
                                    }
                                    if c.alter_inheritability && !c.noinherit {
                                        warn(&table, format!("may check every row of {table}'s children against {} while it blocks reads and writes to them", quote_ident(&c.conname)));
                                    }
                                }
                            }
                            // The partition attached is checked against its bound, and a default
                            // partition for rows of it, unless a check proves them: read above, with
                            // a parent made in the file too.
                            At::AtAttachPartition => {}
                            // Catalog changes that read no row.
                            At::AtAddColumnToView
                            | At::AtColumnDefault
                            | At::AtDropExpression
                            | At::AtSetStatistics
                            | At::AtSetOptions
                            | At::AtResetOptions
                            | At::AtSetStorage
                            | At::AtSetCompression
                            | At::AtDropColumn
                            | At::AtAlterColumnGenericOptions
                            | At::AtChangeOwner
                            | At::AtClusterOn
                            | At::AtDropCluster
                            | At::AtDropOids
                            | At::AtSetRelOptions
                            | At::AtResetRelOptions
                            | At::AtReplaceRelOptions
                            | At::AtEnableTrig
                            | At::AtEnableAlwaysTrig
                            | At::AtEnableReplicaTrig
                            | At::AtDisableTrig
                            | At::AtEnableTrigAll
                            | At::AtDisableTrigAll
                            | At::AtEnableTrigUser
                            | At::AtDisableTrigUser
                            | At::AtEnableRule
                            | At::AtEnableAlwaysRule
                            | At::AtEnableReplicaRule
                            | At::AtDisableRule
                            | At::AtAddInherit
                            | At::AtDropInherit
                            | At::AtAddOf
                            | At::AtDropOf
                            | At::AtReplicaIdentity
                            | At::AtEnableRowSecurity
                            | At::AtDisableRowSecurity
                            | At::AtForceRowSecurity
                            | At::AtNoForceRowSecurity
                            | At::AtGenericOptions
                            | At::AtDetachPartition
                            | At::AtDetachPartitionFinalize
                            | At::AtSetIdentity
                            | At::AtDropIdentity => {}
                            // A column's new type rewrites the table or builds its indexes again,
                            // which the storage after the file says; without either, its checks and
                            // foreign keys are still checked against every row.
                            At::AtAlterColumnType => {
                                retyped.push((table.clone(), cmd.name.clone()));
                            }
                            // A stored column's new expression rewrites the table; a virtual one's is
                            // read for nulls where the column is not null.
                            At::AtSetExpression => {
                                expressed.push((table.clone(), cmd.name.clone()));
                            }
                            // Rewrites, which the storage after the file says: the table's
                            // persistence, access method or tablespace.
                            At::AtSetLogged | At::AtSetUnLogged | At::AtSetAccessMethod | At::AtSetTableSpace => {}
                            // Kinds Postgres makes for itself as it runs a statement, never parsed
                            // from one.
                            At::Undefined | At::AtCookedColumnDefault | At::AtAddIndex | At::AtReAddIndex | At::AtReAddConstraint | At::AtReAddDomainConstraint | At::AtAddIndexConstraint | At::AtReAddComment | At::AtReAddStatistics => {}
                        }
                    }
                    if locks {
                        locked.insert(table);
                    }
                }
                // A partition made of a table that has a default partition: that one is read.
                Some(N::CreateStmt(c)) if c.partbound.is_some() => {
                    if let Some(Some(N::RangeVar(parent))) = c.inh_relations.first().map(|r| r.node.as_ref()) {
                        partitioned.push((places.table(parent).unwrap_or_else(|| named(parent)), None, true, c.partbound.as_ref().is_some_and(|b| b.is_default)));
                    }
                }
                Some(N::IndexStmt(i)) => {
                    let columns: Option<Vec<String>> = i.index_params.iter().map(|p| match &p.node {
                        Some(N::IndexElem(e)) if !e.name.is_empty() => Some(e.name.clone()),
                        _ => None,
                    }).collect();
                    if let (Some(columns), Some(table)) = (columns, i.relation.as_ref()) {
                        named_events.push(Named::Made(places.table(table).unwrap_or_else(|| named(table)), i.idxname.clone(), columns));
                    }
                    if !i.concurrent {
                        made.insert(i.idxname.clone());
                        if let Some((table, r)) = i.relation.as_ref().and_then(|r| Some((places.table(r)?, r))) {
                            if !alone(&table, r) {
                                add(&table, format!("builds an index on {table} while it blocks writes to it"));
                            }
                            locked.insert(table);
                        }
                    }
                }
                Some(N::ReindexStmt(r)) if r.params.iter().any(|p| matches!(&p.node, Some(N::DefElem(d)) if d.defname == "concurrently" && option_on(d))) => {
                    let Some(rel) = &r.relation else { continue };
                    if is(r.kind, syntax::postgres::protobuf::ReindexObjectType::ReindexObjectIndex) {
                        made.insert(rel.relname.clone());
                    } else if is(r.kind, syntax::postgres::protobuf::ReindexObjectType::ReindexObjectTable) {
                        reindexed.extend(places.surely(rel));
                    }
                }
                Some(N::RenameStmt(r)) if is(r.rename_type, ObjectType::ObjectIndex) => {
                    made.insert(r.newname.clone());
                    if let Some(was) = &r.relation {
                        named_events.push(Named::Renamed(named(was), was.relname.clone(), r.newname.clone()));
                    }
                }
                Some(N::TruncateStmt(t)) => {
                    let line = m.sql.get(..raw.stmt_location.max(0) as usize).map_or(0, |s| s.matches('\n').count());
                    for r in &t.relations {
                        if let Some(N::RangeVar(r)) = &r.node {
                            truncated_at.extend(places.surely(r).map(|t| (t, line)));
                            // One whose column the file retyped first was copied with its rows.
                            truncated.extend(places.surely(r).filter(|t| !retyped.iter().chain(&expressed).any(|(table, _)| table == t)));
                        }
                    }
                }
                _ => {}
            }
            if let Some(statement) = raw.stmt.as_ref().and_then(|s| s.node.as_ref()) {
                // A rename, of a table, a column or a constraint, and a move to another schema hold a
                // lock that blocks reads and writes until the file commits; an index's rename doesn't.
                let renamed = match statement {
                    N::RenameStmt(r) if !is(r.rename_type, ObjectType::ObjectIndex) => r.relation.as_ref(),
                    N::AlterObjectSchemaStmt(o) => o.relation.as_ref(),
                    _ => None,
                };
                locked.extend(renamed.and_then(|r| places.table(r)));
                places.follow(statement);
            }
        }
        }
    });
    for (table, column) in named_unproven {
        let what = format!("checks every row of {table} for a null in {} while it blocks reads and writes to it", quote_ident(&column));
        if identified.contains(&(table.clone(), column)) {
            add(&table, what);
        } else {
            tell(&table, what);
        }
    }
    // The default partition a table there before became earlier in the file, by its parent as written.
    let mut attached_defaults: BTreeMap<String, String> = BTreeMap::new();
    for (parent, attached, made, is_default) in &partitioned {
        let literal = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let catalogs = db
            .rows(&format!("select c.oid::regclass::text as d from pg_partitioned_table p join pg_class c on c.oid = p.partdefid where p.partrelid = to_regclass({})", literal(parent)))
            .await
            .ok()
            .and_then(|r| r.first().map(|r| r.text("d").to_string()))
            .filter(|d| before.contains_key(d));
        let default = attached_defaults.get(parent).cloned().or(catalogs);
        if *is_default {
            if let Some(part) = attached {
                attached_defaults.insert(parent.clone(), part.clone());
            }
        }
        if let Some(part) = attached {
            warn(part, format!("may read every row of {part} to check its partition bound and build {parent}'s indexes on it, while it blocks reads and writes to it"));
        }
        if let Some(default) = default.filter(|d| Some(d) != attached.as_ref()) {
            // Made as a partition, the parent is locked too; attached, the default partition alone.
            let blocks = if *made { format!("{parent} and its partitions") } else { "it".to_string() };
            warn(&default, format!("may read every row of {default}, the default partition, for rows of the new bound while it blocks reads and writes to {blocks}"));
        }
    }
    // What a column's new type or expression checks against every row, read before the file runs
    // (a rename after it changes no constraint): its own checks and foreign keys, and those of the
    // tables whose foreign keys reference it; a virtual not null column's new expression. Said
    // where the table the read is of wasn't copied, which says that already.
    let (mut column_reads, mut null_reads): (Vec<Hazard>, Vec<Hazard>) = (Vec::new(), Vec::new());
    for (table, column) in &retyped {
        let literal = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let rows = db
            .rows(&format!(
                "select distinct co.conrelid::regclass::text as t, co.conrelid = r.oid as own from (select to_regclass({}) as oid) r join pg_attribute a on a.attrelid = r.oid and a.attname = {} \
                join pg_constraint co on co.convalidated and ((co.conrelid = r.oid and co.contype in ('c', 'f') and a.attnum = any(co.conkey)) or (co.confrelid = r.oid and co.contype = 'f' and a.attnum = any(co.confkey)))",
                literal(table),
                literal(column)
            ))
            .await
            .unwrap_or_default();
        for r in rows {
            let read = r.text("t").to_string();
            let what = if r.flag("own") {
                format!("may check every row of {read} against the checks and foreign keys on {} while it blocks reads and writes to it", quote_ident(column))
            } else {
                format!("may check every row of {read} against its foreign keys to {table} while it blocks reads and writes to it")
            };
            column_reads.push(Hazard { table: read, what });
        }
    }
    for (table, column) in &expressed {
        let literal = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let read = db
            .rows(&format!("select (attgenerated = 'v' and attnotnull)::text as read from pg_attribute where attrelid = to_regclass({}) and attname = {}", literal(table), literal(column)))
            .await
            .ok()
            .and_then(|r| r.first().map(|r| r.text("read") == "true"))
            .unwrap_or(false);
        if read {
            null_reads.push(Hazard { table: table.clone(), what: format!("checks every row of {table} for a null in {} while it blocks reads and writes to it", quote_ident(column)) });
        }
    }
    // Which index each name the file has moved names, by its schema as the catalog resolves it: the
    // catalog's under its name before the file ran, or the key columns of one the file made. A name
    // with no entry is the catalog's own; one the file moved its index out of holds none.
    let literal = |s: &str| format!("'{}'", s.replace('\'', "''"));
    // A relation's schema: as written, else as the catalog resolves its name.
    let namespace_of = async |db: &mut Db, name: &str| -> Option<String> {
        if let Some((schema, _)) = split_qualified(name) {
            return Some(schema);
        }
        db.rows(&format!("select n.nspname as ns from pg_class c join pg_namespace n on n.oid = c.relnamespace where c.oid = to_regclass({})", literal(name))).await.ok()?.first().map(|r| r.text("ns").to_string())
    };
    let mut bound: BTreeMap<(String, String), Result<String, Vec<String>>> = BTreeMap::new();
    let mut keyed = Vec::new();
    for event in named_events {
        match event {
            Named::Made(table, name, columns) => {
                if let Some(ns) = namespace_of(db, &table).await {
                    bound.insert((ns, name), Err(columns));
                }
            }
            Named::Renamed(written, old, new) => {
                // Unwritten, and where the catalog has none of the name, the one the file made under it.
                let made_as = {
                    let mut by_name = bound.keys().filter(|(_, n)| *n == old).map(|(ns, _)| ns.clone());
                    let first = by_name.next();
                    if by_name.next().is_none() { first } else { None }
                };
                let Some(ns) = namespace_of(db, &written).await.or(made_as) else { continue };
                // An index the name doesn't hold, the file's or the catalog's, Postgres doesn't rename:
                // `if exists` skips it, and without it the file fails.
                let index = match bound.get(&(ns.clone(), old.clone())) {
                    Some(Err(columns)) if columns.is_empty() => continue,
                    Some(index) => index.clone(),
                    None => {
                        let held = format!("select exists (select from pg_class where oid = to_regclass({}) and relkind in ('i', 'I'))::text as held", literal(&written));
                        if !db.rows(&held).await.ok().and_then(|r| r.first().map(|r| r.text("held") == "true")).unwrap_or(false) {
                            continue;
                        }
                        Ok(old.clone())
                    }
                };
                bound.insert((ns.clone(), new), index);
                bound.insert((ns, old), Err(vec![]));
            }
            Named::Keyed(table, index, set, validated, dropped) => {
                let ns = namespace_of(db, &table).await;
                let index = ns.and_then(|ns| bound.get(&(ns, index.clone())).cloned()).unwrap_or(Ok(index));
                keyed.push((table, index, set, validated, dropped));
            }
        }
    }
    for (table, index, set, validated, dropped) in keyed {
        let literal = |s: &str| format!("'{}'", s.replace('\'', "''"));
        let open = match &index {
            Ok(index) => {
                db.rows(&format!(
                    "select a.attname as name from pg_index i join pg_class c on c.oid = i.indexrelid join pg_attribute a on a.attrelid = i.indrelid and a.attnum = any((i.indkey::int2[])[0:i.indnkeyatts - 1])
                    where i.indrelid = to_regclass({}) and c.relname = {} and not a.attnotnull order by a.attnum",
                    literal(&table),
                    literal(index)
                ))
                .await?
            }
            // A name the file moved its index out of holds none.
            Err(columns) if columns.is_empty() => vec![],
            Err(columns) => {
                let names = columns.iter().map(|c| literal(c)).collect::<Vec<_>>().join(", ");
                db.rows(&format!("select attname as name from pg_attribute where attrelid = to_regclass({}) and attname in ({names}) and not attnotnull order by attnum", literal(&table))).await?
            }
        };
        // A not null a validated check proves is set without reading a row.
        let proven = |column: &String| proofs.get(&(table.clone(), column.clone())).is_some_and(|(name, valid)| !dropped.contains(&(table.clone(), name.clone())) && (*valid || validated.contains(&(table.clone(), name.clone()))));
        for column in open.iter().map(|r| r.text("name").to_string()).filter(|c| !set.contains(c) && !proven(c)) {
            add(&table, format!("checks every row of {table} for a null in {} while it blocks reads and writes to it", quote_ident(&column)));
        }
    }
    // A sequence moved to a new start reads each column it gives values to, its table locked
    // against writes until the file commits: every row of a table that was there before, where no
    // index serves the column's max and min (a valid btree index that leads with it, over every
    // row). Which columns those are, and their indexes, is read from the catalog before the file
    // runs and after, running nothing more, a column at a time and by its number, which a rename
    // keeps; what the file changes ahead of the read, from its parse. One the sequence gives values
    // to in both counts; one only after counts where the file sets its default to the sequence, or
    // gives the sequence an owner, ahead of the read; and one only before unless the file changes its default
    // ahead of the read. Likewise an index there before serves the read unless the file drops it
    // ahead of it (or the key it backs), and one there only after where the file makes it ahead of it. Where the sequence
    // isn't found before the file runs (an identity's column renamed in it), what it gives values to
    // after counts.
    let (opens, closes) = crate::diff::postgres::SEQUENCE_READ;
    let lines: Vec<&str> = m.sql.lines().collect();
    let reads: Vec<(usize, &str)> = lines.iter().enumerate().filter(|(_, l)| l.contains("set_config('reylo.sequence_goal', goal::text")).filter_map(|(k, l)| l.strip_prefix(opens).and_then(|rest| rest.split_once(closes)).map(|(s, _)| (k, s))).filter(|(_, s)| crate::held::one_expression(s)).collect();
    // Each column the sequence gives values to: its table, the table's oid and name, its number and
    // name, and the indexes that serve it.
    type Fed = Vec<(String, String, String, String, String, Vec<String>)>;
    let fed = |sequence: &str| {
        format!(
            "select format('%s', c.rel) as t, c.rel::oid::text as oid, (select relname from pg_class where oid = c.rel) as rel, a.attnum::text as num, c.attname::text as col, \
            coalesce((select string_agg(x.relname, ' ') from pg_index i join pg_class x on x.oid = i.indexrelid join pg_am am on am.oid = x.relam \
              where i.indrelid = c.rel and i.indkey[0] = a.attnum and i.indisvalid and i.indpred is null and am.amname = 'btree'), '') as served \
            from (select ({sequence})::regclass as s) q, lateral ({}) c left join pg_attribute a on a.attrelid = c.rel and a.attname = c.attname where c.plain",
            crate::diff::postgres::sequence_columns("q.s")
        )
    };
    let columns = |rows: &[crate::db::Row]| -> Fed { rows.iter().map(|r| (r.text("t").to_string(), r.text("oid").to_string(), r.text("rel").to_string(), r.text("num").to_string(), r.text("col").to_string(), r.text("served").split_whitespace().map(String::from).collect())).collect() };
    let mut was: Vec<Option<Fed>> = Vec::new();
    for (_, sequence) in &reads {
        let known = db.rows(&format!("select ({sequence})::regclass is not null as known")).await.ok().and_then(|r| r.first().map(|r| r.flag("known"))).unwrap_or(false);
        was.push(if known { db.rows(&fed(sequence)).await.ok().map(|rows| columns(&rows)) } else { None });
    }
    // The indexes each key dropped ahead of a read takes with it: its own and, under a partitioned
    // table, those attached beneath it; a constraint the catalog doesn't hold yet (made in the
    // file) by its name, as Postgres names a key's index.
    let mut aheads = ahead_of_reads(&m.sql);
    for ahead in aheads.iter_mut().filter(|a| !a.keys.is_empty()) {
        let literal = |t: &str| format!("'{}'", t.replace('\'', "''"));
        let names = ahead.keys.iter().flat_map(|(tables, k)| tables.iter().map(move |t| (t, k))).map(|(t, k)| format!("({}, {})", literal(t), literal(k))).collect::<Vec<_>>().join(", ");
        // A key owns its index; a foreign key only names the one it references, which stays.
        let rows = db
            .rows(&format!(
                "with recursive k as (select n.conindid as i from pg_constraint n join pg_class t on t.oid = n.conrelid where (t.relname, n.conname) in ({names}) and n.contype in ('p', 'u', 'x') and n.conindid <> 0 \
                union select h.inhrelid from pg_inherits h join k on h.inhparent = k.i) select relname from k join pg_class c on c.oid = k.i"
            ))
            .await
            .unwrap_or_default();
        let known: BTreeSet<(String, String)> = db.rows(&format!("select t.relname, n.conname from pg_constraint n join pg_class t on t.oid = n.conrelid where (t.relname, n.conname) in ({names})")).await.unwrap_or_default().iter().map(|r| (r.text("relname").to_string(), r.text("conname").to_string())).collect();
        ahead.indexes.extend(rows.iter().map(|r| r.text("relname").to_string()));
        // One drop, under whichever of its names the catalog knows: by its name alone where neither.
        let unknown: Vec<String> = ahead.keys.iter().filter(|(tables, k)| !tables.iter().any(|t| known.contains(&(t.clone(), k.clone())))).map(|(_, k)| k.clone()).collect();
        ahead.indexes.extend(unknown);
    }
    // The file runs once, with a note taken after each statement of what Postgres then says of it. A
    // run the notes themselves fail is undone whole, and the file runs as written.
    let tables: Vec<&str> = before.values().filter(|s| s.kind != "i").map(|s| s.oid.as_str()).collect();
    let noted = if tables.is_empty() || crate::sql::runs_alone(&m.sql, Dialect::Postgres) { None } else { crate::observed::File::of(&m.sql, &tables) };
    let mut noted = noted.map(|file| (Migration { sql: file.sql.clone(), ..m.clone() }, file));
    if let Some((with_notes, _)) = &noted {
        if run(db, with_notes).await.is_err() {
            noted = None;
            // The note's query outlasts the rollback, and the next file prepares its own.
            let _ = db.exec("deallocate reylo_note").await;
        }
    }
    let seen = match &noted {
        Some((_, file)) => file.seen(db).await,
        None => {
            run(db, m).await?;
            None
        }
    };
    // A partition goes by the partitioned table where the file locks that too: a lock taken there
    // reaches each of its partitions, which one database may have and another not.
    let whole = |table: &str| -> String {
        let root = before.get(table).filter(|s| s.root != s.oid && seen.as_ref().is_some_and(|seen| seen.held.contains(&s.root))).and_then(|s| before.iter().find(|(_, r)| r.oid == s.root));
        root.map_or(table, |(root, _)| root.as_str()).to_string()
    };
    let mut found: Vec<String> = Vec::new();
    for (k, ((at, sequence), was)) in reads.iter().zip(&was).enumerate() {
        let now = db.rows(&fed(sequence)).await.map(|rows| columns(&rows)).unwrap_or_default();
        let ahead = aheads.get(k).cloned().unwrap_or_default();
        let owner = db.rows(&format!("select relname from pg_class where oid = ({sequence})::regclass")).await.ok().and_then(|r| r.first().map(|r| r.text("relname").to_string())).unwrap_or_default();
        // Served where the read runs: by an index there before that the file doesn't drop ahead of
        // it, or one there after that the file makes ahead of it.
        let dropped = |i: &String| ahead.indexes.contains(i);
        let served = |then: &[String], after: &[String]| then.iter().any(|i| after.contains(i) || !dropped(i)) || after.iter().any(|i| !then.contains(i) && ahead.indexes.contains(i));
        let mut read: Vec<String> = Vec::new();
        match was {
            None => read.extend(now.iter().filter(|(_, _, _, _, _, after)| after.is_empty()).map(|(_, oid, _, _, _, _)| oid.clone())),
            Some(was) => {
                for (_, oid, rel, num, col, after) in &now {
                    let unserved = match was.iter().find(|(_, o, _, n, _, _)| o == oid && n == num) {
                        Some((_, _, _, _, _, then)) => !served(then, after),
                        // Given to the column ahead of the read: by a default set there, or ownership.
                        None => (ahead.fed.contains(&(rel.clone(), col.clone(), owner.clone())) || ahead.owned.contains(&owner)) && !served(&[], after),
                    };
                    if unserved {
                        read.push(oid.clone());
                    }
                }
                // Taken from the column after the read, where no default change ahead of it took it.
                for (_, oid, rel, _, col, then) in was.iter().filter(|(_, o, _, n, _, _)| !now.iter().any(|(_, o2, _, n2, _, _)| o2 == o && n2 == n)) {
                    if !served(then, &[]) && !ahead.defaults.contains(&(rel.clone(), col.clone())) {
                        read.push(oid.clone());
                    }
                }
            }
        }
        // By the name it had before the file, as every lock's table goes.
        for (table, _) in read.iter().filter_map(|oid| before.iter().find(|(_, s)| s.oid == *oid)) {
            if !truncated_at.iter().any(|(t, line)| t == table && line < at) && !found.contains(table) {
                found.push(table.clone());
            }
        }
    }
    for table in &found {
        // A new identity's file holds the lock its adding takes, which blocks reads too.
        let blocks = if identified.iter().any(|(t, _)| t == table) { "reads and writes" } else { "writes" };
        add(table, format!("reads every row of {table} while it blocks {blocks} to it, to move a sequence past them"));
    }
    // A table renamed keeps its storage; one given new storage was copied, but for a truncate,
    // which empties it at once. An index given new storage on a table that wasn't copied was
    // built again, reading every row while its table's lock blocks reads and writes.
    let after = storage(db).await?;
    let moved = |s: &Stored| after.values().any(|a| a.oid == s.oid && a.file != s.file);
    // A table emptied with its partitioned table, or by a cascade, gets new storage with no row copied.
    let emptied = |oid: &str| seen.as_ref().is_some_and(|seen| seen.emptied.contains(oid));
    let mut copied: BTreeSet<String> = BTreeSet::new();
    for (table, s) in before.iter().filter(|(_, s)| s.kind == "r" || s.kind == "m") {
        if !truncated.contains(table) && moved(s) && !emptied(&s.oid) {
            copied.insert(table.clone());
            let table = whole(table);
            hazards.retain(|h| h.table != table);
            hazards.push(Hazard { what: format!("rewrites {table}, copying every row while it blocks reads and writes to it"), table });
        }
    }
    for (reads, list) in [(column_reads, &mut unknown), (null_reads, &mut told)] {
        for hazard in reads {
            if !copied.contains(&hazard.table) && !list.contains(&hazard) {
                list.push(hazard);
            }
        }
    }
    // Postgres builds an index again under its name with a new oid, so an index is followed by its
    // name: there with other storage, where the file didn't make one of that name itself, nor drop its
    // table and make another.
    let kept = |table: &str| before.get(table).is_some_and(|b| after.values().any(|a| a.oid == b.oid));
    let rebuilt = |name: &str, s: &Stored| after.get(name).is_some_and(|a| a.kind == "i" && (a.oid != s.oid || a.file != s.file)) && kept(&s.table);
    for (index, s) in before.iter().filter(|(_, s)| s.kind == "i") {
        if !truncated.contains(&s.table) && !copied.contains(&s.table) && !reindexed.contains(&s.table) && !made.contains(&s.name) && rebuilt(index, s) && !before.get(&s.table).is_some_and(|t| emptied(&t.oid)) {
            let table = whole(&s.table);
            let hazard = Hazard { what: format!("builds {index} again, reading every row of {table} while it blocks reads and writes to it"), table };
            if !hazards.contains(&hazard) {
                hazards.push(hazard);
            }
        }
    }
    let by_oid: BTreeMap<&str, (&String, &str)> = before.iter().filter(|(_, s)| s.kind != "i").map(|(table, s)| (s.oid.as_str(), (table, s.kind.as_str()))).collect();
    let named = |oid: &str| by_oid.get(oid).copied();
    let mut waits: Vec<Wait> = Vec::new();
    for w in seen.iter().flat_map(|seen| &seen.waits) {
        // Nobody writes to a materialized view, and a table truncated has no row to read.
        let (Some((table, "r" | "p")), Some((read, _))) = (named(&w.table), named(&w.read)) else { continue };
        if truncated_at.iter().any(|(t, line)| t == read && *line <= w.line) {
            continue;
        }
        let (table, read) = (whole(table), whole(read));
        // One dropped for good leaves nothing to write to once the wait ends.
        if !before.get(&table).is_some_and(|b| after.values().any(|a| a.oid == b.oid || (&a.schema, &a.name) == (&b.schema, &b.name))) {
            continue;
        }
        let it = if table == read { "it" } else { table.as_str() };
        let modes = if w.reads_too { "reads and writes" } else { "writes" };
        let what = match (w.sure, w.earlier) {
            (true, true) => format!("reads every row of {read} while an earlier statement's lock blocks writes to {it}"),
            (true, false) => format!("reads every row of {read} while it blocks {modes} to {it}"),
            (false, true) => format!("may read every row of {read} while an earlier statement's lock blocks writes to {it}"),
            (false, false) => format!("may read every row of {read} while it blocks {modes} to {it}"),
        };
        waits.push(Wait { hazard: Hazard { table, what }, read, sure: w.sure });
    }
    Ok(Watched { hazards, told, unknown, waits, ..Watched::default() })
}

#[cfg(test)]
mod tests {

    #[test]
    fn an_index_name_keeps_a_space_beyond_ascii_and_its_case_beyond_ascii() {
        let c = super::NAMED.captures("create unique index Édition\u{3000} on t (x)").unwrap();
        assert_eq!(super::stored(&c[3]), "Édition\u{3000}");
        assert_eq!(super::stored(&super::NAMED.captures("CREATE INDEX IF NOT EXISTS T_X ON t (x)").unwrap()[3]), "t_x");
    }

    #[test]
    fn what_a_file_changes_ahead_of_each_read_is_read_from_its_parse() {
        let read = "do $reylo$ declare s regclass := 'public.order_no'; goal numeric := 1000; begin perform set_config('reylo.sequence_goal', goal::text, true); end $reylo$;";
        let sql = format!(
            "comment on sequence order_no is 'Generates orders id values';\nalter table orders alter column total set default nextval('public.order_no'::regclass);\nalter table orders alter column code set default nextval('other_no');\nalter table orders alter column dotted set default nextval('public.\"order.no\"');\nalter table orders rename to purchases;\nalter table purchases drop constraint orders_pk;\ndrop index \"orders$Idx\", ORDERS_ID;\nalter sequence tag_no owned by tags.id;\n{read}\nalter table orders alter column id drop default;\ndrop index later_idx;\n{read}\n"
        );
        let aheads = super::ahead_of_reads(&sql);
        assert_eq!(aheads.len(), 2);
        let first = &aheads[0];
        assert_eq!(first.defaults.iter().cloned().collect::<Vec<_>>(), [("orders".to_string(), "code".to_string()), ("orders".to_string(), "dotted".to_string()), ("orders".to_string(), "total".to_string())], "a comment's words change nothing");
        assert_eq!(first.fed.iter().cloned().collect::<Vec<_>>(), [("orders".to_string(), "code".to_string(), "other_no".to_string()), ("orders".to_string(), "dotted".to_string(), "order.no".to_string()), ("orders".to_string(), "total".to_string(), "order_no".to_string())]);
        assert_eq!(first.indexes.iter().cloned().collect::<Vec<_>>(), ["orders$Idx", "orders_id"]);
        assert_eq!(first.keys, [(vec!["orders".to_string(), "purchases".to_string()], "orders_pk".to_string())]);
        assert_eq!(first.owned.iter().cloned().collect::<Vec<_>>(), ["tag_no"]);
        assert!(aheads[1].defaults.contains(&("orders".to_string(), "id".to_string())) && aheads[1].indexes.contains("later_idx"));
    }


    use super::*;

    fn plan(statements: &[&str]) -> Plan {
        Plan { statements: statements.iter().map(|s| s.to_string()).collect(), ..Plan::default() }
    }

    fn existing(names: &[&str]) -> Existing {
        Existing::of(names)
    }

    fn strings(statements: &[&str]) -> Vec<String> {
        statements.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn asks_mysql_to_change_a_table_letting_writes_through() {
        // An index made or dropped on its own, as `alter table` says it.
        let as_alter = |sql: &str| index_as_alter(&crate::sql::tokenize(sql, Dialect::Mysql)).map(|s| s.text);
        for (sql, alter) in [
            ("create index i on t (v)", Some("alter table t add index i (v)")),
            ("create index i type btree on t (v)", Some("alter table t add index i type btree (v)")),
            ("create index j on t ((cast(d->>'$.a' as char(9)))) invisible", Some("alter table t add index j ((cast(d->>'$.a' as char(9)))) invisible")),
            ("create unique index i using btree on `t` (a(10), b desc) comment 'x' algorithm = inplace lock=none", Some("alter table `t` add unique index i using btree (a(10), b desc) comment 'x', algorithm=inplace, lock=none")),
            ("CREATE FULLTEXT INDEX f ON t (s)", Some("alter table t add FULLTEXT index f (s)")),
            ("drop index i on t lock=none", Some("alter table t drop index i, lock=none")),
            ("drop index `i` on t", Some("alter table t drop index `i`")),
            ("drop index i on db.t", None),
            ("create index i on db.t (v)", None),
            ("create table t (id int)", None),
            ("drop table t", None),
            ("create trigger i before insert on t for each row set new.v = 1", None),
        ] {
            assert_eq!(as_alter(sql).as_deref(), alter, "{sql}");
        }
        let options = syntax::mysql::Options::default();
        for enables in ["alter table t enable keys", "alter table `t` rename to u, enable keys", "ALTER TABLE t ENABLE /* x */ KEYS, rename as u", "alter table t /*!50000 enable keys */", "alter table t disable keys, enable keys"] {
            assert_eq!(switches_keys(enables, options), Some(true), "{enables}");
        }
        for not in ["alter table t disable keys", "alter table t enable keys, disable keys", "alter table t rename to u", "alter table t rename as u", "alter table t rename u", "alter table t rename to `enable keys`", "alter table t comment 'enable keys'", "alter table t add column enable int, add index `keys` (enable)", "alter table t /*!90000 enable keys, */ rename to u", "alter table t no such clause, enable keys", "alter table t rename to \"u\""] {
            assert_ne!(switches_keys(not, options), Some(true), "{not}");
        }
        assert_eq!(Some(true), switches_keys("alter table t /*!90000 enable keys, */ rename to u", syntax::mysql::Options { version: 90001, ..options }));
        assert_eq!(Some(true), switches_keys("alter table t rename to \"u\", enable keys", syntax::mysql::Options { ansi_quotes: true, ..options }));
        let tried = |s: &str| with_option(s, "lock=none").map(|(t, s)| format!("{t}: {s}"));
        // Only the algorithm the try opens with goes, not a name or a string that reads as one.
        for (forced, plain) in [
            ("alter table c algorithm=inplace, modify column `algorithm=inplace x` varchar(21)", "alter table c modify column `algorithm=inplace x` varchar(21)"),
            ("alter table c algorithm=inplace, comment 'algorithm=inplace, '", "alter table c comment 'algorithm=inplace, '"),
            ("alter table c algorithm=inplace partition by hash (id) partitions 4", "alter table c partition by hash (id) partitions 4"),
        ] {
            assert_eq!(unforced(forced), plain);
        }
        assert_eq!(tried("alter table people modify column mood enum('ok') not null").as_deref(), Some("people: alter table people lock=none, modify column mood enum('ok') not null"));
        assert_eq!(tried("alter table readings\n  modify column level tinyint,\n  modify column code varchar(3)").as_deref(), Some("readings: alter table readings\n  lock=none, modify column level tinyint,\n  modify column code varchar(3)"));
        // A partitioning clause takes the option before it with no comma.
        assert_eq!(tried("alter table m partition by hash (id) partitions 4").as_deref(), Some("m: alter table m lock=none partition by hash (id) partitions 4"));
        assert_eq!(tried("alter table `order` remove partitioning").as_deref(), Some("order: alter table `order` lock=none remove partitioning"));
        assert_eq!(tried("alter table `a``` modify column n bigint").as_deref(), Some("a`: alter table `a``` lock=none, modify column n bigint"));
        let made = |there: &str| {
            let mut made = BTreeSet::new();
            mysql_make_tables("create table `a``` (id int); create table if not exists `B` (id int); create table C (id int)", &[there.to_string()].into(), &mut made);
            made
        };
        assert_eq!(made("b"), ["a`".to_string(), "c".to_string()].into());
        assert_eq!(made("a"), ["a`".to_string(), "b".to_string(), "c".to_string()].into());
        assert_eq!(tried("alter table m add partition (partition p2 values less than (3))").as_deref(), Some("m: alter table m lock=none, add partition (partition p2 values less than (3))"));
        assert_eq!(tried("create table t (id int)"), None);
        assert_eq!(tried("alter table app.users add column bio text"), None);
        // On a copy of the table.
        let engine = |table: &str| match table {
            "t" | "order" => Some(("InnoDB", true)),
            "nokey" => Some(("InnoDB", false)),
            "my" => Some(("MyISAM", true)),
            _ => None,
        };
        let reads = |s: &str| read_alter(s, "probe", options, engine).asks;
        let tried = |instant: &str, own: bool, in_place: bool, beside: Option<bool>| {
            let with = |algorithm: &str| format!("alter table probe algorithm={algorithm}{instant}");
            Some(Asks::Try(Try { instant: with("instant"), in_place, own: own.then(|| with("inplace")), beside, guessed: false, assumed: false }))
        };
        // One that names its own algorithm or lock is tried as it names; else in place too, its instant
        // try's refusal standing where MySQL refuses that as well.
        let tries = |instant: &str, own: bool, in_place: bool| match own {
            true => tried(instant, true, in_place, None),
            false => tried(instant, true, in_place, Some(false)).map(|asks| match asks {
                Asks::Try(t) => Asks::Try(Try { assumed: true, ..t }),
                other => other,
            }),
        };
        for (sql, instant) in [
            ("alter table `order` rename column n to m", ", rename column n to m"),
            ("alter table t rename to u, modify column v bigint", ", modify column v bigint"),
            ("alter table t remove partitioning", " remove partitioning"),
            ("alter table t add column n int partition by hash (id) partitions 4", ", add column n int partition by hash (id) partitions 4"),
            ("alter table t rename u, comment 'algorithm=copy, rename to u' partition by key () partitions 2", ", comment 'algorithm=copy, rename to u' partition by key () partitions 2"),
            ("alter table t reorganize partition p1 into (partition p1 values less than (3))", ", reorganize partition p1 into (partition p1 values less than (3))"),
            ("alter table t add partition (partition p2 values less than (3))", ", add partition (partition p2 values less than (3))"),
            ("alter table t add column n int /*!90000 , lock=none */", ", add column n int"),
            ("alter table t rename column a to b, rename to u", ", rename column a to b"),
            ("alter table m drop check c", ", drop check c"),
            ("alter table m comment 'x'", ", comment 'x'"),
            // A check dropped, or added or altered and not enforced, is left out of the try.
            ("alter table t drop check c, add column n int", ", add column n int"),
            ("alter table t add constraint c check (n > 0) not enforced, add column n int", ", add column n int"),
            ("alter table t alter check c not enforced, modify column v bigint, drop check d", ", modify column v bigint"),
            ("alter table t drop check c, drop check d remove partitioning", " remove partitioning"),
            ("alter table t add column n int check (n > 0)", ", add column n int check (n > 0)"),
            ("alter table t drop primary key", ", drop primary key"),
            ("alter table t drop index `PRIMARY`", ", drop index `PRIMARY`"),
            ("alter table t comment 'x' engine = innodb", ", comment 'x' engine = innodb"),
        ] {
            assert_eq!(reads(sql), tries(instant, false, false), "{sql}");
        }
        // Beside an index's change, the rest is made in place, where an index added reads every row.
        for (sql, instant, builds) in [
            ("alter table t drop foreign key f, add column n int", ", drop foreign key f, add column n int", false),
            ("alter table t drop constraint f, add column n int", ", drop constraint f, add column n int", false),
            ("alter table t rename index a to b, add column n int", ", rename index a to b, add column n int", false),
            ("alter table t drop check c, rename key a to b, add column n int", ", rename key a to b, add column n int", false),
            ("alter table t drop foreign key f remove partitioning", ", drop foreign key f remove partitioning", false),
            ("alter table t drop index a, rename column x to y", ", drop index a, rename column x to y", false),
            ("alter table t drop index a, drop column c", ", drop index a, drop column c", false),
            ("alter table t drop index a, add index a (n, m)", ", drop index a, add index a (n, m)", true),
            ("alter table t rename key a to b, add unique key c (n)", ", rename key a to b, add unique key c (n)", true),
            ("alter table t drop index a, add constraint c unique (n)", ", drop index a, add constraint c unique (n)", true),
            ("alter table t drop index a, add constraint primary key (id)", ", drop index a, add constraint primary key (id)", true),
            ("alter table t drop index a, add fulltext index f (s)", ", drop index a, add fulltext index f (s)", true),
            ("alter table nokey rename index a to b, add column n int", ", rename index a to b, add column n int", false),
            ("alter table t drop foreign key f, algorithm=inplace, rename column a to b", ", drop foreign key f, rename column a to b", false),
            // Without a primary key of its own, the index InnoDB takes as the table's may be the one dropped.
            ("alter table nokey drop index a", ", drop index a", false),
            ("alter table nokey drop key a, comment 'x'", ", drop key a, comment 'x'", false),
            ("alter table nokey drop constraint a, add column n int", ", drop constraint a, add column n int", false),
            ("alter table nokey drop index a, add index a (n, m)", ", drop index a, add index a (n, m)", true),
        ] {
            assert_eq!(reads(sql), tried(instant, true, false, Some(builds)), "{sql}");
        }
        // On a table whose engine isn't known, which InnoDB may make an index's change of in place only,
        // and which is else taken to be copied.
        for (sql, instant) in [("alter table m rename index a to b", ", rename index a to b"), ("alter table m drop index a", ", drop index a")] {
            let Some(Asks::Try(t)) = tried(instant, true, false, Some(false)) else { unreachable!() };
            assert_eq!(reads(sql), Some(Asks::Try(Try { guessed: true, ..t })), "{sql}");
        }
        assert!(matches!(reads("alter table m rename index a to b, lock=none"), Some(Asks::Try(Try { guessed: false, .. }))));
        for (sql, instant, in_place) in [
            ("alter table t algorithm inplace, rename to u, modify column v int, lock=none", ", modify column v int", false),
            ("alter table t lock=none partition by hash (id) partitions 4", " partition by hash (id) partitions 4", false),
            ("alter table t add column n int /*!50000 , lock=none */ /*!90000 , algorithm=copy */", ", add column n int", false),
            ("alter table t algorithm=copy, add column n int, algorithm=default", ", add column n int", false),
            ("alter table t algorithm=inplace, add column n int, algorithm=instant", ", add column n int", false),
            ("alter table t add column n int, algorithm=inplace", ", add column n int", true),
            ("alter table t drop n, algorithm=inplace", ", drop n", true),
            ("alter table t drop check c, add column n int, algorithm=inplace", ", add column n int", true),
        ] {
            assert_eq!(reads(sql), tries(instant, true, in_place), "{sql}");
        }
        assert_eq!(read_alter("alter table t drop index \"PRIMARY\"", "probe", syntax::mysql::Options { ansi_quotes: true, ..options }, engine).asks, tries(", drop index \"PRIMARY\"", false, false));
        assert_eq!(read_alter("alter table \"t\" add column n int", "probe", syntax::mysql::Options { ansi_quotes: true, ..options }, |_| Some(("InnoDB", true))).asks, tries(", add column n int", true, false));
        let copies = ["alter table t add column n int, algorithm=copy", "alter table t algorithm = instant, add column n int, ALGORITHM COPY", "alter table t rename to u, /*!50000 algorithm=copy */", "alter table t algorithm=copy, drop partition p", "alter table t algorithm=copy, add partition (partition p2 values less than (3))"];
        // An enforced check added, on any engine, and a MyISAM table's checks changed.
        let checked = ["alter table t add constraint c check (n > 0)", "alter table t add check (n > 0), add column n int", "alter table t drop check c, add constraint c check (n > 1) enforced", "alter table m add constraint check (n > 0)", "alter table my drop check c", "alter table my add check (n > 0) not enforced", "alter table my alter check c not enforced", "alter table my drop constraint c", "alter table t drop foreign key f, enable keys", "alter table t drop check c, disable keys", "alter table t comment 'x', disable keys", "alter table t alter check c enforced, add check (v > 0)", "alter table t add constraint d check (v > 0), alter check c enforced"];
        for sql in copies.into_iter().chain(checked) {
            assert_eq!(reads(sql), Some(Asks::Copy), "{sql}");
        }
        let nothing = ["alter table t rename to u", "alter table t rename as `u`", "alter table t rename = u, lock=exclusive", "alter table t rename u, algorithm=inplace", "alter table t drop foreign key f, drop check c", "alter table t lock=none", "alter table m drop foreign key f", "alter table m enable keys", "alter table t rename u, disable keys, enable keys"];
        // What reads no row of an InnoDB table.
        let reads_none = ["alter table t comment 'x', comment 'y'", "alter table t drop check c, comment 'x'", "alter table t add constraint c check (v > 0) not enforced, auto_increment = 5", "alter table t drop foreign key f, rename key a to b", "alter table t rename index a to b", "alter table t drop check c", "alter table t drop constraint c, drop index a, drop key b", "alter table t add constraint c check (n > 0) not enforced, alter check d not enforced, rename index a to b", "alter table t comment 'x'", "alter table t auto_increment = 5", "alter table t comment = 'x' auto_increment 5", "alter table t drop index a, rename index b to c, drop foreign key f"];
        for sql in nothing.into_iter().chain(reads_none) {
            assert_eq!(reads(sql), Some(Asks::Nothing), "{sql}");
        }
        let unknown = ["alter table t exchange partition p with table x", "alter table t check partition p", "alter table t optimize partition p", "alter table t repair partition p", "alter table t analyze partition p", "alter table t import partition p tablespace", "alter table t algorithm=copy, truncate partition p", "alter table t algorithm=copy, discard partition p tablespace", "alter table t algorithm=copy, discard tablespace", "alter table t algorithm=copy, import tablespace", "alter table t algorithm=copy, secondary_unload"];
        // A check enforced again reads every row only where it wasn't enforced.
        // An index's change beside the table's comment reads no row from MySQL 8.4.13, as far as 8.4 goes.
        for (version, asks) in [(80038, Asks::Copy), (80412, Asks::Copy), (80413, Asks::Nothing), (80499, Asks::Nothing), (90100, Asks::Unknown)] {
            let options = syntax::mysql::Options { version, ..options };
            for sql in ["alter table t drop index a, comment 'x'", "alter table t rename index a to b, auto_increment = 5", "alter table t drop check c, drop key a, comment 'x'"] {
                assert_eq!(read_alter(sql, "probe", options, engine).asks, Some(match asks { Asks::Copy => Asks::Copy, Asks::Nothing => Asks::Nothing, _ => Asks::Unknown }), "{version} {sql}");
            }
        }
        // Without a primary key of its own, the index InnoDB takes as the table's may be the one dropped.
        for sql in unknown.into_iter().chain(["alter table my alter check c enforced", "alter table t drop foreign key f, comment 'x'", "alter table t alter check c enforced", "alter table t alter constraint c enforced, add column n int", "alter table m alter check c enforced"]) {
            assert_eq!(reads(sql), Some(Asks::Unknown), "{sql}");
        }
        assert_eq!(reads("alter table t no such clause"), None);
        let read = |s: &str| {
            let r = read_alter(s, "probe", options, |_| Some(("InnoDB", true)));
            (r.table, r.text)
        };
        assert_eq!(read("alter table /*!90000 posts */ `a``b` comment 'x partition by y', drop /* z */ column c"), (Some("a`b".into()), "alter table `a``b` comment '', drop column c".into()));
        assert_eq!(read("alter table app.users comment \"x\""), (None, "alter table app.users comment ''".into()));
        assert_eq!(read("alter table t add c int invisible comment 'x'"), (None, "alter table t add c int invisible comment 'x'".into()));
        assert_eq!(read("alter table /*!90000 posts */ users add c int invisible").0, Some("users".into()));
        let after = |s: &str| {
            let r = read_alter(s, "probe", options, |table| (table == "t").then_some(("InnoDB", true)));
            (r.renames, r.unchecks, r.neutral)
        };
        for neutral in ["alter table t add column n int", "alter table t drop foreign key f, rename index a to b", "alter table t drop foreign key f", "alter table t lock=none, add n int, add m int"] {
            assert_eq!(after(neutral), (None, false, true), "{neutral}");
        }
        for not in ["alter table t rename column a to b", "alter table t add column n int, rename column a to b", "alter table t add column n int remove partitioning", "alter table t drop column n", "alter table t add c int invisible", "alter table t add column n int, algorithm=copy", "alter table t check partition p"] {
            assert_eq!(after(not), (None, not.contains("invisible"), false), "{not}");
        }
        for (sql, neutral) in [("alter table t drop check c", true), ("alter table m drop check c", false), ("alter table t add column n int, drop check c", true), ("alter table t drop constraint c", true), ("alter table t alter check c not enforced", true), ("alter table t algorithm=copy, drop check c", false)] {
            assert_eq!(after(sql), (None, false, neutral), "{sql}");
        }
        for renames in ["alter table t rename to u", "alter table t rename `u`", "alter table t add column n int, rename as u", "alter table t algorithm=copy, rename = u", "alter table t rename to v, rename to u"] {
            assert_eq!(after(renames).0, Some(Some("u".into())), "{renames}");
        }
        assert_eq!(after("alter table t add c int invisible, rename u").0, Some(None));
        // One the grammar doesn't read.
        let texts = |s: &str| match read_text(s, "probe", options) {
            Some(Text::Try(tried, own)) => Some((tried, own)),
            _ => None,
        };
        for (sql, copies) in [("add c int invisible, algorithm=copy", true), ("algorithm copy, add c int invisible, rename u", true), ("algorithm=inplace, add c int invisible, ALGORITHM = COPY", true), ("algorithm=copy, add c int invisible, algorithm=default", false), ("add c int invisible comment ', algorithm=copy'", false), ("modify column algorithm int invisible", false), ("algorithm=copy, truncate partition p, no such clause", false), ("algorithm=copy, discard tablespace, no such clause", false), ("add c int invisible /*!90000 , algorithm=copy */", false)] {
            assert_eq!(read_text(&format!("alter table t {sql}"), "probe", options) == Some(Text::Copy), copies, "{sql}");
        }
        assert_eq!(read_text("alter table \"t\" add c int invisible, algorithm=copy", "probe", options), Some(Text::Copy));
        assert_eq!(texts("alter table `t` modify column h int not null invisible"), Some(("alter table probe algorithm=instant, modify column h int not null invisible".into(), false)));
        assert_eq!(texts("alter table t rename column a to b, add c int invisible, lock=none"), Some(("alter table probe algorithm=instant, rename column a to b, add c int invisible, lock=none".into(), true)));
        assert_eq!(texts("alter table t modify column exchange int invisible comment 'a\\'b'"), Some(("alter table probe algorithm=instant, modify column exchange int invisible comment 'a\\'b'".into(), false)));
        for moves in ["alter table t add c int invisible, rename to u", "alter table t add c int invisible, rename u", "alter table t exchange partition p with table x, no such clause", "alter table t check partition p extended", "alter table t analyze partition all", "alter table \"t\" add c int invisible", "alter table app.t add c int invisible", "alter table /*!90000 posts , */ t add c int invisible", "alter table t add c int invisible, rename /*!90000 column */ u"] {
            assert_eq!(texts(moves), None, "{moves}");
        }
        let (bare, quotes) = (syntax::mysql::Options { backslash_escapes: false, ..options }, syntax::mysql::Options { ansi_quotes: true, ..options });
        for (sql, options, tried) in [("comment 'a\\b'", bare, false), ("comment 'a'", bare, true), ("comment 'a\\b'", quotes, true), ("comment 'a\\b\"'", quotes, false), ("comment '\"'", quotes, true), ("comment 'a\\b\"'", options, true)] {
            assert_eq!(read_text(&format!("alter table t add c int invisible {sql}"), "probe", options).is_some(), tried, "{sql}");
        }
        assert_eq!(mysql_hazard("alter table m reorganize partition p1, pmax into (partition p2 values less than (3), partition pmax values less than maxvalue)", "m", false), "reorganizes m's partitions p1, pmax, copying their rows while it blocks writes to it");
        assert_eq!(mysql_hazard("alter table m partition by hash (id) partitions 4", "m", false), "partitions m anew, copying every row while it blocks writes to it");
        assert_eq!(mysql_hazard("alter table p modify column n bigint", "p", true), "rewrites p, copying every row while it blocks reads and writes to it");
        assert_eq!(mysql_hazard("alter table p add fulltext index f (body)", "p", false), "blocks writes to p while it reads every row");
        assert_eq!(named_lock("alter table p modify column n bigint, lock = shared").map(|(l, ..)| l).as_deref(), Some("SHARED"));
        assert_eq!(named_lock("alter table p lock=exclusive, modify column n bigint, lock=default").map(|(l, s, e)| format!("{l} {s} {e}")).as_deref(), Some("DEFAULT 59 66"));
        assert_eq!(named_lock("alter table p add column lock int"), None);
    }

    /// A statement of a try that MySQL fails for the moment is asked again until it answers, as a read of
    /// InnoDB's tables that finds a tablespace missing or loses a deadlock. One MySQL refuses for what it
    /// says, one with a number MySQL 8.4 doesn't list, or the client's own, is its refusal at once; one
    /// someone stopped is never started again; and one that fails for the moment every time is left
    /// unanswered. One after which the session isn't as the statement found it ends the tries at once,
    /// with the shadow unknown, whatever its number.
    #[tokio::test(flavor = "current_thread")]
    async fn a_try_asks_again_what_mysql_failed_for_the_moment() {
        use crate::db::Ran;
        let mut db = Db::Sqlite(rusqlite::Connection::open_in_memory().unwrap());
        let failed = |code: Option<&str>| Error { code: code.map(String::from), ..Error::new(String::new()) };
        let cases = [(2, Some("1812"), false, 3, "answered"), (1, Some("1213"), false, 2, "answered"), (1, Some("1845"), false, 1, "refused"), (1, Some("3959"), false, 1, "refused"), (1, Some("6999"), false, 1, "refused"), (1, None, false, 1, "refused"), (1, Some("1317"), false, 1, "unanswered"), (1, Some("1053"), false, 1, "unanswered"), (ASKS, Some("1205"), false, ASKS, "unanswered"), (1, Some("1317"), true, 1, "unknown"), (1, Some("1213"), true, 1, "unknown")];
        for (fails, code, changed, asks, says) in cases {
            let mut asked = 0;
            let answer = Tries(&mut db)
                .asked(async |_: &mut Db| {
                    asked += 1;
                    match asked <= fails {
                        true if changed => Err(Ran::Partly(failed(code))),
                        true => Err(Ran::Failed(failed(code))),
                        false => Ok(()),
                    }
                })
                .await;
            let got = match answer {
                Ok(Ok(())) => "answered",
                Ok(Err(Refusal(_))) => "refused",
                Err(Ended::Unchecked(_)) => "unanswered",
                Err(Ended::Unknown(_)) => "unknown",
            };
            assert_eq!((asked, got), (asks, says), "{code:?} {changed}");
        }
        // What is stopped is the server's state, MySQL lists it so.
        assert!(STOPPED.iter().all(|n| reylo_engine::server_errors::MYSQL_SERVER.iter().any(|&(listed, _)| listed == *n)));
    }

    /// A MySQL session that answers each statement as `answer` says, with no server, and keeps every
    /// statement it was sent; a wait between asks takes no time.
    struct Scripted {
        sent: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        answer: fn(&str) -> Result<Vec<crate::db::Row>, Error>,
    }

    impl crate::db::Session for Scripted {
        fn dialect(&self) -> Dialect {
            Dialect::Mysql
        }

        fn rows<'a>(&'a mut self, sql: &'a str) -> crate::db::Answer<'a, Vec<crate::db::Row>> {
            self.sent.lock().unwrap().push(sql.to_string());
            let answer = (self.answer)(sql);
            Box::pin(async move { answer })
        }

        fn exec<'a>(&'a mut self, sql: &'a str) -> crate::db::Answer<'a, ()> {
            let ran = self.rows(sql);
            Box::pin(async move { ran.await.map(drop) })
        }

        fn exec_with<'a>(&'a mut self, sql: &'a str, _: &'a [&'a str]) -> crate::db::Answer<'a, ()> {
            self.exec(sql)
        }

        fn sleep<'a>(&'a mut self, _: u64) -> crate::db::Answer<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    /// The catalog of a database with one InnoDB table, `users`, with a primary key, as the tries read
    /// it, and the server's lock wait, as a run reads it; every other statement runs.
    fn users_only(sql: &str) -> Option<Result<Vec<crate::db::Row>, Error>> {
        let row = |pairs: &[(&str, &str)]| crate::db::Row::new(pairs.iter().map(|(c, _)| c.to_string()).collect(), pairs.iter().map(|(_, v)| Some(v.to_string())).collect());
        let rows = if sql.contains("@@global.lock_wait_timeout") {
            vec![row(&[("w", "31536000")])]
        } else if sql.contains("table_type = 'BASE TABLE'") || sql.contains("constraint_type = 'PRIMARY KEY'") {
            vec![row(&[("t", "users")])]
        } else if sql.contains("coalesce(engine, '') as e") {
            vec![row(&[("t", "users"), ("e", "InnoDB")])]
        } else {
            return None;
        };
        Some(Ok(rows))
    }

    /// The file `sql`, watched on a session that answers as `answer` says: its result, how many copies
    /// its tries made, and every statement sent.
    async fn watched_on(sql: &str, answer: fn(&str) -> Result<Vec<crate::db::Row>, Error>) -> (Result<Watched, Error>, usize, Vec<String>) {
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut db = Db::Host(Box::new(Scripted { sent: sent.clone(), answer }));
        let file = Migration { name: "locked".into(), time: String::new(), path: Default::default(), sql: sql.into() };
        let watched = run_watched(&mut db, &file).await;
        let sent = sent.lock().unwrap().clone();
        let copies = sent.iter().filter(|s| s.starts_with("create table __reylo_lock_probe_0 like")).count();
        (watched, copies, sent)
    }

    /// What a watched run says, each line as the dry run and `migrate new` print it under the migration.
    fn said(watched: &Watched) -> Vec<String> {
        watched.hazards.iter().chain(&watched.told).chain(&watched.unknown).map(|h| h.what.clone()).collect()
    }

    /// A try MySQL stops ends the file's tries, never a verdict: an instant try killed on a copy that took
    /// an earlier statement's change is never tried again on a copy of the table as it was, which may
    /// answer otherwise (`row_format`, compressed there and dynamic on the copy). The file then runs as
    /// written, and its locks are said to be unchecked.
    #[tokio::test(flavor = "current_thread")]
    async fn a_stopped_try_leaves_the_file_s_locks_unchecked() {
        fn answer(sql: &str) -> Result<Vec<crate::db::Row>, Error> {
            if sql.contains("algorithm=instant") {
                return Err(Error { code: Some("1317".into()), ..Error::new("Query execution was interrupted".into()) });
            }
            users_only(sql).unwrap_or(Ok(vec![]))
        }
        let (watched, copies, sent) = watched_on("lock tables users write; alter table users rename index a to b; alter table users add column n int; unlock tables", answer).await;
        assert_eq!(said(&watched.unwrap()), ["couldn't be checked for what it blocks: Query execution was interrupted"]);
        assert_eq!(copies, 1);
        assert!(sent.iter().any(|s| s == "alter table users add column n int"), "the file ran: {sent:?}");
    }

    /// A single change whose `lock=none` try MySQL stops runs as written, its locks unchecked: what
    /// `migrate new` writes for it is the plan, with that line under it, never a plan that failed.
    #[tokio::test(flavor = "current_thread")]
    async fn a_stopped_lock_none_try_runs_the_change_as_written() {
        fn answer(sql: &str) -> Result<Vec<crate::db::Row>, Error> {
            if sql.contains("lock=none") {
                return Err(Error { code: Some("1317".into()), ..Error::new("Query execution was interrupted".into()) });
            }
            users_only(sql).unwrap_or(Ok(vec![]))
        }
        let (watched, _, sent) = watched_on("alter table users add column n int", answer).await;
        assert_eq!(said(&watched.unwrap()), ["couldn't be checked for what it blocks: Query execution was interrupted"]);
        assert!(sent.iter().any(|s| s == "alter table users add column n int"), "the change ran: {sent:?}");
    }

    /// A `lock=none` try that MySQL ran, but after which it couldn't set the session's mode back, ends the
    /// tries with the shadow unknown: the change is in place, so it never runs again as written.
    #[tokio::test(flavor = "current_thread")]
    async fn a_try_whose_session_isn_t_set_back_runs_nothing_more() {
        fn answer(sql: &str) -> Result<Vec<crate::db::Row>, Error> {
            // The session's mode as it was, set back after the change.
            if sql == "set session sql_mode = ''" {
                return Err(Error { code: Some("1317".into()), ..Error::new("Query execution was interrupted".into()) });
            }
            users_only(sql).unwrap_or(Ok(vec![]))
        }
        let (watched, _, sent) = watched_on("alter table users add column n int", answer).await;
        assert_eq!(watched.err().and_then(|e| e.code).as_deref(), Some("1317"));
        assert_eq!(sent.iter().filter(|s| s.starts_with("alter table users")).collect::<Vec<_>>(), ["alter table users lock=none, add column n int"], "{sent:?}");
    }

    /// A failure in a MySQL script once one of its statements has run leaves the session another, whatever
    /// failed after it (a later statement here; on a shadow's own connection, the read of the session
    /// that follows a statement as well); one before, with the session set back, leaves it as it was.
    #[tokio::test(flavor = "current_thread")]
    async fn a_script_s_failure_after_a_statement_ran_leaves_it_changed() {
        use crate::db::Ran;
        fn answer(sql: &str) -> Result<Vec<crate::db::Row>, Error> {
            if sql.starts_with("alter table b") {
                return Err(Error { code: Some("1060".into()), ..Error::new("Duplicate column name 'y'".into()) });
            }
            Ok(vec![])
        }
        let mut db = Db::Host(Box::new(Scripted { sent: Default::default(), answer }));
        let kind = |ran: Result<(), Ran>| match ran {
            Ok(()) => "ran",
            Err(Ran::Partly(_)) => "changed",
            Err(Ran::Failed(_)) => "as it was",
            Err(Ran::Waited(_) | Ran::Broke(..)) => "other",
        };
        assert_eq!(kind(db.script_ran("alter table a add column x int; alter table b add column y int").await), "changed");
        assert_eq!(kind(db.script_ran("alter table b add column y int").await), "as it was");
        assert_eq!(kind(db.script_ran("alter table a add column x int").await), "ran");
    }

    /// A MySQL file whose statement gave up waiting for a lock runs again, but not once a change of it
    /// is in place: a backup that starts during a trigger's swap holds back the statement after its
    /// `alter table`. Nor does a data change whose rollback isn't known to have undone it all.
    #[tokio::test(flavor = "current_thread")]
    async fn a_change_mysql_committed_runs_once_whatever_waits_after_it() {
        fn waits(sql: &str, on: &str) -> Result<Vec<crate::db::Row>, Error> {
            match sql.starts_with(on) {
                true => Err(Error { code: Some("1205".into()), ..Error::new("Lock wait timeout exceeded; try restarting transaction".into()) }),
                false => Ok(vec![]),
            }
        }
        async fn runs(answer: fn(&str) -> Result<Vec<crate::db::Row>, Error>, sql: &str, first: &str) -> usize {
            let sent = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
            let mut db = Db::Host(Box::new(Scripted { sent: sent.clone(), answer }));
            let m = crate::commands::Migration { name: "20261027100000_swap.sql".into(), time: String::new(), path: Default::default(), sql: sql.into() };
            assert!(crate::commands::run(&mut db, &m).await.is_err());
            let sent = sent.lock().unwrap();
            sent.iter().filter(|s| s.starts_with(first)).count()
        }
        // The codes of the warnings after the statement that waited, and after the rollback, of which the
        // session keeps `most`: none where it can't be read, `late` where it can only after the rollback.
        fn warned(sql: &str, waited: &[&str], back: &[&str], most: &str) -> Result<Vec<crate::db::Row>, Error> {
            std::thread_local!(static BACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
            let row = |column: &str, value: &str| crate::db::Row::new(vec![column.into()], vec![Some(value.into())]);
            match sql {
                "show warnings" => Ok(if BACK.get() { back } else { waited }.iter().map(|code| row("Code", code)).collect()),
                "select @@max_error_count" if most.is_empty() || (most == "late" && !BACK.get()) => Err(Error::new("Connection lost".into())),
                "select @@max_error_count" => Ok(vec![row("m", if most == "late" { "1024" } else { most })]),
                _ => {
                    BACK.set(sql == "rollback");
                    waits(sql, "update")
                }
            }
        }
        let swap = "lock tables users write;\nalter table users add column n int;\ndrop trigger users_touch;\ncreate trigger users_touch before update on users for each row set new.n = 1;\nunlock tables;\n";
        assert_eq!(runs(|sql| waits(sql, "drop trigger"), swap, "alter table").await, 1);
        assert_eq!(runs(|sql| waits(sql, "alter table"), swap, "alter table").await, 10);
        assert_eq!(runs(|sql| waits(sql, "alter table"), "alter table users add column n int", "alter table").await, 10);
        let data = "insert into log values (1);\nupdate users set n = 1;\n";
        assert_eq!(runs(|sql| warned(sql, &["1205"], &[], "1024"), data, "insert").await, 10);
        assert_eq!(runs(|sql| warned(sql, &["1287", "1205"], &[], "1024"), data, "insert").await, 10);
        assert_eq!(runs(|sql| warned(sql, &["1205"], &["1196"], "1024"), data, "insert").await, 1);
        assert_eq!(runs(|sql| warned(sql, &["1205"], &[], ""), data, "insert").await, 1);
        assert_eq!(runs(|sql| warned(sql, &["1205"], &[], "1"), data, "insert").await, 1);
        // With `innodb_rollback_on_timeout`, the wait rolls back and warns itself, and the rollback after doesn't.
        assert_eq!(runs(|sql| warned(sql, &["1205", "1196"], &[], "1024"), data, "insert").await, 1);
        assert_eq!(runs(|sql| warned(sql, &["1205", "1196"], &[], "late"), data, "insert").await, 1);
        // What follows a procedure with a `case` is sent with it, so the procedure may be in place.
        let hidden = "create procedure p(x int) begin case x when 1 then select 1; else select 2; end case; end; alter table users add column n int;";
        assert_eq!(runs(|sql| waits(sql, "create procedure"), hidden, "create procedure").await, 1);
        assert_eq!(runs(|sql| waits(sql, "create procedure"), "create procedure p() begin select 1; select 2; end;", "create procedure").await, 10);
        // A procedure called may have committed before it waited, but not a statement before the call.
        let called = "update users set n = 1;\ncall refresh();\n";
        assert_eq!(runs(|sql| warned(sql, &["1205"], &[], "1024"), called, "update").await, 10);
        assert_eq!(runs(|sql| waits(sql, "call"), called, "update").await, 1);
        assert_eq!(runs(|sql| waits(sql, "execute"), "execute refresh", "execute").await, 1);
    }

    /// An index built beside the rest is the answer itself: InnoDB's ids, which MySQL leaves unanswered
    /// here, are never read for it, and so never end the tries.
    #[tokio::test(flavor = "current_thread")]
    async fn an_index_built_beside_reads_no_ids() {
        fn answer(sql: &str) -> Result<Vec<crate::db::Row>, Error> {
            if sql.contains("algorithm=instant") {
                return Err(Error { code: Some("1846".into()), ..Error::new("ALGORITHM=INSTANT is not supported. Try ALGORITHM=COPY/INPLACE.".into()) });
            }
            if sql.contains("information_schema.innodb_tables") {
                return Err(Error { code: Some("1812".into()), ..Error::new("Tablespace is missing for table other/fts_1_index_1.".into()) });
            }
            users_only(sql).unwrap_or(Ok(vec![]))
        }
        let (watched, copies, sent) = watched_on("lock tables users write; alter table users add column n int, add index kn (n); unlock tables", answer).await;
        assert_eq!(said(&watched.unwrap()), ["blocks reads and writes to users while it reads every row"]);
        assert_eq!(copies, 1);
        assert!(!sent.iter().any(|s| s.contains("information_schema.innodb_tables")), "{sent:?}");
    }

    /// A copy whose cleanup MySQL leaves unanswered fails the watched run: the shadow is no longer the one
    /// the file runs on, and a later try never meets the copy left behind, which MySQL would refuse to make
    /// again, read as one that can't be copied.
    #[tokio::test(flavor = "current_thread")]
    async fn a_copy_left_behind_ends_the_file_s_tries() {
        fn answer(sql: &str) -> Result<Vec<crate::db::Row>, Error> {
            let waited = || Err(Error { code: Some("1205".into()), ..Error::new("Lock wait timeout exceeded; try restarting transaction".into()) });
            if sql.starts_with("alter table __reylo_lock_probe_0 rename index") || sql.starts_with("drop table if exists __reylo_lock_probe_0") {
                return waited();
            }
            users_only(sql).unwrap_or(Ok(vec![]))
        }
        let (watched, copies, _) = watched_on("lock tables users write; alter table users rename index a to b; alter table users add column n int; alter table users add column m int; unlock tables", answer).await;
        assert_eq!(watched.err().and_then(|e| e.code).as_deref(), Some("1205"));
        assert_eq!(copies, 1);
    }

    /// A migration that gave up waiting for a lock says how long its tries took together, as measured:
    /// here, where each waits a tenth of a second and a pause between them takes no time, a second, not
    /// the pauses' sum or the last try's wait.
    #[tokio::test(flavor = "current_thread")]
    async fn a_lock_wait_given_up_on_says_the_time_it_took() {
        fn answer(sql: &str) -> Result<Vec<crate::db::Row>, Error> {
            if sql == "alter table users add column n int" {
                std::thread::sleep(std::time::Duration::from_millis(100));
                return Err(Error { code: Some("1205".into()), ..Error::new("Lock wait timeout exceeded; try restarting transaction".into()) });
            }
            users_only(sql).unwrap_or(Ok(vec![]))
        }
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut db = Db::Host(Box::new(Scripted { sent: sent.clone(), answer }));
        let file = Migration { name: "locked".into(), time: String::new(), path: Default::default(), sql: "alter table users add column n int".into() };
        let started = std::time::Instant::now();
        let e = run(&mut db, &file).await.unwrap_err();
        let took = started.elapsed().as_secs_f64().round() as u64;
        assert_eq!(e.code.as_deref(), Some("reylo-lock-held"));
        assert_eq!(sent.lock().unwrap().iter().filter(|s| *s == "alter table users add column n int").count(), 10);
        let said: u64 = e.message.split(" tries over ").nth(1).and_then(|rest| rest.split(' ').next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{}", e.message));
        assert!((1..=took).contains(&said), "{}", e.message);
    }

    /// A session that couldn't be set back runs nothing more, whatever the change asked for came to, and
    /// says the change's own failure first.
    #[test]
    fn a_session_not_set_back_ends_the_tries() {
        let e = |m: &str| Error::new(m.into());
        let failed: [fn() -> Asked<()>; 3] = [|| Ok(Err(Refusal(Error::new("reset".into())))), || Err(Ended::Unchecked(Error::new("reset".into()))), || Err(Ended::Unknown(Error::new("reset".into())))];
        for reset in failed {
            assert!(matches!(settled(Ok(Ok(Told::Waited)), reset()), Err(Ended::Unknown(e)) if e.message == "reset"));
            assert!(matches!(settled(Ok(Ok(Told::Ran)), reset()), Err(Ended::Unknown(e)) if e.message == "reset"));
            assert!(matches!(settled(Err(Ended::Unchecked(e("change"))), reset()), Err(Ended::Unknown(e)) if e.message == "change"));
            assert!(matches!(settled(Ok(Err(Refusal(e("change")))), reset()), Err(Ended::Unknown(e)) if e.message == "change"));
            assert!(matches!(settled(Err(Ended::Unknown(e("change"))), reset()), Err(Ended::Unknown(e)) if e.message == "change"));
        }
        let reset = || Ok(Ok(()));
        assert!(matches!(settled(Ok(Ok(Told::Waited)), reset()), Ok(Ok(Told::Waited))));
        assert!(matches!(settled(Ok(Err(Refusal(e("no")))), reset()), Ok(Err(Refusal(_)))));
        assert!(matches!(settled(Ok(Ok(Told::Lost(e("gone")))), reset()), Err(Ended::Unchecked(e)) if e.message == "gone"));
        assert!(matches!(settled(Err(Ended::Unknown(e("change"))), reset()), Err(Ended::Unknown(_))));
    }

    /// Only a wait for the table is an answer, and only it is cancelled: not one for another lock, here a
    /// row's, which runs out by itself. No test here may take a lock past its own tables, as a backup's,
    /// which holds up every other test's changes on the server they share. On the one `REYLO_TEST_MYSQL`
    /// names.
    #[cfg(feature = "cli")]
    #[tokio::test(flavor = "current_thread")]
    async fn a_wait_for_another_lock_is_no_answer() {
        let Ok(url) = std::env::var("REYLO_TEST_MYSQL") else { return };
        let name = format!("reylo_waits_{}", std::process::id());
        let mut db = Db::Mysql(crate::db::open_mysql(&format!("{}/mysql", url.trim_end_matches('/'))).await.unwrap());
        db.exec(&format!("create database {name}")).await.unwrap();
        db.exec(&format!("use {name}")).await.unwrap();
        db.exec("create table r (id int not null primary key, v int)").await.unwrap();
        db.exec("insert into r values (1, 1)").await.unwrap();
        db.exec("set session innodb_lock_wait_timeout = 1, lock_wait_timeout = 2").await.unwrap();
        let mut reader = db.beside().await.unwrap().unwrap();
        reader.exec("start transaction").await.unwrap();
        reader.rows("select v from r where id = 1 for update").await.unwrap();
        match ask(&mut db, &mut reader, "update r set v = 2 where id = 1").await {
            Err(ran) => assert_eq!(ran.into_error().code.as_deref(), Some("1205")),
            told => panic!("{told:?}"),
        }
        let told = ask(&mut db, &mut reader, "alter table r lock=none, add key k (v)").await;
        assert!(matches!(told, Ok(Told::Waited)), "{told:?}");
        reader.exec("rollback").await.unwrap();
        let left = db.rows("select v, (select count(*) from information_schema.statistics where table_schema = database() and index_name = 'k') as k from r").await.unwrap();
        assert_eq!((left[0].text("v"), left[0].text("k")), ("1", "0"));
        db.exec(&format!("drop database {name}")).await.unwrap();
    }

    /// A partition dropped, which MySQL waits for before it reads the lock asked for, is said to block
    /// writes where MySQL copies the table for it: with `algorithm=copy`, or with `old_alter_table` on. On
    /// the server `REYLO_TEST_MYSQL` names.
    #[cfg(feature = "cli")]
    #[tokio::test(flavor = "current_thread")]
    async fn a_dropped_partition_blocks_writes_where_mysql_copies_its_table() {
        let Ok(url) = std::env::var("REYLO_TEST_MYSQL") else { return };
        let name = format!("reylo_parts_{}", std::process::id());
        let mut db = Db::Mysql(crate::db::open_mysql(&format!("{}/mysql", url.trim_end_matches('/'))).await.unwrap());
        db.exec(&format!("create database {name}")).await.unwrap();
        db.exec(&format!("use {name}")).await.unwrap();
        let reads = "blocks writes to r while it reads every row";
        for (old, change, says) in [("off", "drop partition p0", ""), ("on", "drop partition p0", reads), ("off", "algorithm=copy, drop partition p0", reads), ("off", "algorithm=`copy`, drop partition p0", reads), ("off", "/*!99999 algorithm=copy, */ drop partition p0", ""), ("off", "algorithm=copy, /*!99999 algorithm=inplace, */ drop partition p0", reads), ("on", "algorithm=inplace, drop partition p0", ""), ("off", "optimize partition p0", "")] {
            db.exec("drop table if exists r").await.unwrap();
            db.exec("create table r (id int not null primary key, v int) partition by range (id) (partition p0 values less than (10), partition p1 values less than (20))").await.unwrap();
            db.exec(&format!("set session old_alter_table = {old}")).await.unwrap();
            let file = Migration { name: "r".into(), time: String::new(), path: Default::default(), sql: format!("alter table r {change}") };
            let found = run_watched(&mut db, &file).await.unwrap();
            assert_eq!(said(&found).join(" / "), says, "{old}: {change}");
        }
        db.exec(&format!("drop database {name}")).await.unwrap();
    }

    /// A change a deploy asked for is only taken for one that never ran where its table was held to the
    /// end, or where MySQL refused it.
    #[test]
    fn a_change_asked_for_unheld_may_have_run() {
        use crate::db::Ran;
        let failed = |code: Option<&str>| Err(Ran::Failed(Error { code: code.map(String::from), ..Error::new("e".into()) }));
        assert!(matches!(may_have_run(Ok(Told::Ran), true), Ok(Told::Ran)));
        assert!(matches!(may_have_run(Ok(Told::Waited), true), Ok(Told::Waited)));
        assert!(matches!(may_have_run(failed(Some("1846")), false), Err(Ran::Failed(_))));
        for told in [Ok(Told::Ran), failed(None), failed(Some("2013")), failed(Some("1317"))] {
            assert!(matches!(may_have_run(told, false), Err(Ran::Partly(_))));
        }
    }

    /// A table named in double quotes, as `ANSI_QUOTES` reads them, on the server `REYLO_TEST_MYSQL`
    /// names and skipped without it.
    #[cfg(feature = "cli")]
    #[tokio::test(flavor = "current_thread")]
    async fn reads_a_mysql_table_named_in_double_quotes() {
        let Ok(url) = std::env::var("REYLO_TEST_MYSQL") else { return };
        let name = format!("reylo_quotes_{}", std::process::id());
        let mut db = Db::Mysql(crate::db::open_mysql(&format!("{}/mysql", url.trim_end_matches('/'))).await.unwrap());
        db.exec(&format!("create database {name}")).await.unwrap();
        db.exec(&format!("use {name}")).await.unwrap();
        db.exec("set session sql_mode = concat(@@session.sql_mode, ',ANSI_QUOTES')").await.unwrap();
        db.exec("create table `t\"t` (id int not null, v int, s int, primary key (id))").await.unwrap();
        db.exec("create table keyed (id int not null, v int, primary key (id), key (v)) engine=myisam").await.unwrap();
        db.exec("insert into keyed values (1, 1), (2, 2)").await.unwrap();
        db.exec("create table part (id int not null, v int) engine=myisam").await.unwrap();
        for plain in ["spare", "other", "one", "two", "three", "four"] {
            db.exec(&format!("create table {plain} (id int not null, v int, primary key (id))")).await.unwrap();
        }
        for merge in ["merged", "gathered"] {
            db.exec(&format!("create table {merge} (id int not null, v int) engine=merge union=(part)")).await.unwrap();
        }
        db.exec("create table part_keyed (id int not null, v int, key a (v)) engine=myisam").await.unwrap();
        db.exec("create table merged_keyed (id int not null, v int, key a (v)) engine=merge union=(part_keyed)").await.unwrap();
        db.exec("alter table keyed disable keys").await.unwrap();
        db.exec("create table ck (id int not null, v int, primary key (id), constraint ck_v check (v < 100))").await.unwrap();
        // A table InnoDB keeps has an id, which a table of another engine hasn't, nor one a user can't read.
        assert!(innodb_ids(&mut Tries(&mut db), "spare").await.unwrap().is_some());
        assert_eq!(innodb_ids(&mut Tries(&mut db), "keyed").await.unwrap(), None);
        let user = format!("reylo_np_{}", std::process::id());
        db.exec(&format!("create user '{user}'@'%'")).await.unwrap();
        db.exec(&format!("grant all on {name}.* to '{user}'@'%'")).await.unwrap();
        let at = url.find('@').expect("a user in the URL");
        let mut plain = Db::Mysql(crate::db::open_mysql(&format!("mysql://{user}{}/{name}", url[at..].trim_end_matches('/'))).await.unwrap());
        let unread = innodb_ids(&mut Tries(&mut plain), "spare").await;
        db.exec(&format!("drop user '{user}'@'%'")).await.unwrap();
        assert!(matches!(unread, Ok(None)));
        for (sql, says) in [
            ("alter table \"t\"\"t\" add column n int", ""),
            ("alter table \"t\"\"t\" modify column v bigint", "rewrites t\"t, copying every row while it blocks writes to it"),
            ("lock tables \"t\"\"t\" write; alter table \"t\"\"t\" add key ks (s); alter table \"t\"\"t\" drop key ks; unlock tables", "may block reads and writes to t\"t while it reads every row: it couldn't be tried as written on an empty copy"),
            ("lock tables one write, two write; alter table one rename to old; rename table two to one; alter table one modify column v bigint; unlock tables", "may block reads and writes to one while it reads every row: it couldn't be tried as written on an empty copy"),
            ("lock tables three write, four write; drop table three; alter table four rename to three; alter table three modify column v bigint; unlock tables", "may block reads and writes to three while it reads every row: it couldn't be tried as written on an empty copy"),
            ("lock tables spare write, other write; drop table spare; alter table other add column n int invisible, rename to spare; alter table spare modify column v bigint; unlock tables", "may block reads and writes to other while it reads every row: it couldn't be tried as written on an empty copy / may block reads and writes to spare while it reads every row: it couldn't be tried as written on an empty copy"),
            ("alter table \"merged\" add key kv (v)", "may block writes to merged while it reads every row: its engine may keep no rows of its own"),
            ("lock tables gathered write; alter table gathered comment 'x', algorithm=copy; unlock tables", "may block reads and writes to gathered while it reads every row: it couldn't be tried as written on an empty copy"),
            ("lock tables merged_keyed write; set @n = 1; drop index a on merged_keyed; unlock tables", "may block reads and writes to merged_keyed while it reads every row: it couldn't be tried as written on an empty copy"),
            ("alter table \"t\"\"t\" modify column v int, lock=shared", "may block writes to t\"t while it reads every row: it names its own lock"),
            ("alter table \"t\"\"t\" modify column v bigint, lock=exclusive", "may block reads and writes to t\"t while it reads every row: it names its own lock"),
            ("lock tables \"t\"\"t\" write; alter table \"t\"\"t\" modify column s bigint; unlock tables", "rewrites t\"t, copying every row while it blocks reads and writes to it"),
            ("alter table \"keyed\" rename to \"kept\", enable keys", "blocks reads and writes to keyed while it reads every row"),
            ("lock tables ck write; alter table ck drop check ck_v; alter table ck add constraint ck_w check (v < 50); unlock tables", "blocks reads and writes to ck while it reads every row"),
            ("alter table \"kept\" rename to \"keyed\", modify column v bigint", "rewrites kept, copying every row while it blocks writes to it"),
            ("alter table \"keyed\" rename to \"kept\", modify column v int", "rewrites keyed, copying every row while it blocks writes to it"),
        ] {
            let file = Migration { name: "quoted".into(), time: String::new(), path: Default::default(), sql: sql.into() };
            let found = run_watched(&mut db, &file).await.unwrap();
            assert_eq!(found.hazards.iter().chain(&found.unknown).map(|h| h.what.as_str()).collect::<Vec<_>>().join(" / "), says, "{sql}");
        }
        // With `old_alter_table` on, MySQL copies the table for a change that names no algorithm.
        db.exec("create table aged (id int not null, v int, primary key (id))").await.unwrap();
        db.exec("create table split (id int not null, v int, primary key (id)) partition by range (id) (partition p0 values less than (10))").await.unwrap();
        db.exec("set session old_alter_table = on").await.unwrap();
        for (sql, says) in [("lock tables aged write; alter table aged add column n int; unlock tables", "blocks reads and writes to aged while it reads every row"), ("lock tables aged write; alter table aged add column m int, algorithm=instant; unlock tables", ""), ("lock tables aged write; alter table aged add column o int, algorithm=default; unlock tables", "blocks reads and writes to aged while it reads every row"), ("lock tables aged write; alter table aged comment 'x'; unlock tables", "blocks reads and writes to aged while it reads every row"), ("lock tables split write; alter table split truncate partition p0; unlock tables", ""), ("lock tables aged write; alter table aged add tablespace int; unlock tables", "blocks reads and writes to aged while it reads every row"), ("lock tables split write; alter table split optimize partition p0; unlock tables", "blocks reads and writes to split while it reads every row")] {
            let file = Migration { name: "aged".into(), time: String::new(), path: Default::default(), sql: sql.into() };
            let found = run_watched(&mut db, &file).await.unwrap();
            assert_eq!(found.hazards.iter().chain(&found.unknown).map(|h| h.what.as_str()).collect::<Vec<_>>().join(" / "), says, "{sql}");
        }
        db.exec("set session old_alter_table = off").await.unwrap();
        assert!(mysql_reading(&mut Tries(&mut db)).await.unwrap().backslash_escapes);
        db.exec("set session sql_mode = concat(@@session.sql_mode, ',NO_BACKSLASH_ESCAPES')").await.unwrap();
        assert!(!mysql_reading(&mut Tries(&mut db)).await.unwrap().backslash_escapes);
        // `without` leaves out a table's lines, whether they are known.
        let line = |table: &str| Hazard { table: table.into(), what: String::new() };
        let of = || Watched { hazards: vec![line("a"), line("B")], unknown: vec![line("B"), line("c")], ..Watched::default() };
        let left = of().without(&["b".to_string()].into_iter().collect(), Dialect::Mysql);
        assert_eq!((left.hazards, left.unknown), (vec![line("a")], vec![line("c")]));
        // What an executable comment holds is read as the server's version says.
        let written = db.rows("select version() as v").await.unwrap()[0].text("v").to_string();
        let version = written.split(|c: char| !c.is_ascii_digit()).take(3).fold(0, |v, n| v * 100 + n.parse::<u32>().unwrap());
        for (asks, says) in [(version, 1), (version + 1, 0)] {
            let file = Migration { name: "versioned".into(), time: String::new(), path: Default::default(), sql: format!("lock tables \"t\"\"t\" write; alter table \"t\"\"t\" add column c{asks} int /*!{asks} , algorithm=copy */; unlock tables") };
            assert_eq!(run_watched(&mut db, &file).await.unwrap().hazards.len(), says, "{asks}");
        }
        // A file that fails leaves the session no lock.
        let file = Migration { name: "fails".into(), time: String::new(), path: Default::default(), sql: "lock tables kept write; alter table kept disable keys; alter table kept enable keys; alter table kept drop column nope; unlock tables".into() };
        assert!(run_watched(&mut db, &file).await.is_err());
        db.exec("create table free (id int)").await.unwrap();
        db.exec(&format!("drop database {name}")).await.unwrap();
        fn mysql_tables_made<'a>(sqls: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
            let mut made = BTreeSet::new();
            sqls.into_iter().for_each(|sql| mysql_make_tables(sql, &BTreeSet::new(), &mut made));
            made
        }
        assert!(mysql_tables_made(["create table \"t\"\"t\" (id int)"]).contains("t\"t"));
        let pairs = |s: &str| renamed_pairs(&crate::sql::tokenize(s, Dialect::Mysql));
        assert_eq!(pairs("rename table a to `B`, c to d"), Some(vec!["a".into(), "b".into(), "c".into(), "d".into()]));
        assert_eq!(pairs("RENAME TABLES a TO b"), Some(vec!["a".into(), "b".into()]));
        for unread in ["rename table app.a to b", "rename table a to app.b", "rename table a", "rename user a to b", "rename table a to b c", "rename table `ΟΣ` to b", "rename table a to Ä"] {
            assert_eq!(pairs(unread), None, "{unread}");
        }
        for rename in ["alter table a rename to b", "alter table a rename `b`", "alter table a add c int, rename as b, add d int", "alter table a rename = b", "rename table x to y, a to b", "rename tables a to b"] {
            assert!(mysql_tables_made(["create table b (id int)", rename]).is_empty(), "{rename}");
            assert!(mysql_tables_made([rename, "create table b (id int)"]).contains("b"), "{rename}");
        }
        for rename in ["alter table a rename to b", "rename table x to y, a to b"] {
            let made = mysql_tables_made(["create table a (id int)", rename]);
            assert!(made.contains("a") && made.contains("b"), "{rename}: {made:?}");
        }
        for not in ["alter table a rename column c to b", "alter table a rename index c to b", "alter table a rename key c to b", "alter table a comment 'rename to b'", "alter table b add c int"] {
            assert!(mysql_tables_made(["create table b (id int)", not]).contains("b"), "{not}");
        }
    }

    /// The line that names a table a file blocks, as the database prints the name or as a person may
    /// write it.
    #[test]
    fn a_file_names_the_tables_it_blocks() {
        use Dialect::{Mysql, Postgres};
        assert_eq!(blocks_lines(["orders", "billing.\"Order\"", "orders"]), ["-- blocks writes: orders", "-- blocks writes: billing.\"Order\""]);
        // Each table as the database prints it, and the schema and name it is.
        let left = |sql: &str, blocked: &[(&str, &str, &str)], d: Dialect| -> Vec<String> {
            let blocked = blocked.iter().map(|(shown, schema, name)| (*shown, Table { schema: schema.to_string(), name: name.to_string(), ..Table::default() })).collect();
            unsaid(sql, blocked, d).into_iter().collect()
        };
        let orders = ("orders", "public", "orders");
        let billing = ("billing.orders", "billing", "orders");
        let archive = ("archive.orders", "archive", "orders");
        let quoted = ("\"Orders\"", "public", "Orders");
        let dotted = ("\"a.b\"", "public", "a.b");
        for (said, table, names) in [
            ("orders", orders, true),
            ("Orders", orders, true),
            ("public.orders", orders, true),
            ("archive.orders", orders, false),
            ("orders", billing, true),
            ("BILLING.\"orders\"", billing, true),
            ("public.orders", billing, false),
            ("\"Orders\"", orders, false),
            ("orders", quoted, false),
            ("\"Orders\"", quoted, true),
            ("\"a.b\"", dotted, true),
            ("a.b", dotted, false),
            ("b", dotted, false),
            ("orders_old", orders, false),
            ("", orders, false),
        ] {
            assert_eq!(left(&format!("-- blocks writes: {said}\nselect 1;"), &[table], Postgres).is_empty(), names, "{said} for {table:?}");
        }
        for (said, table, names) in [("orders", "orders", true), ("`Orders`", "orders", true), ("shop.orders", "orders", true), ("orders", "order lines", false), ("`order lines`", "order lines", true), ("a`b", "a`b", true), ("order.items", "order.items", true), ("`order.items`", "order.items", true)] {
            assert_eq!(left(&format!("-- blocks writes: {said}\nselect 1;"), &[(table, "", table)], Mysql).is_empty(), names, "{said} for {table}");
        }
        let says = |sql: &str| left(sql, &[orders], Postgres).is_empty();
        assert!(says("-- loses data: orders.note\r\n\r\n--blocks writes: users\n  -- blocks writes:  orders  \r\nselect 1;"));
        assert!(says("set time zone 'UTC';\n-- blocks writes: orders\nselect 2;"));
        assert!(!says("select '\n-- blocks writes: orders\n';"));
        assert!(!says("/*\n-- blocks writes: orders\n*/"));
        // Tables of one name: a line with no schema is the one printed so, else the only one left.
        let (first, second) = (("orders", "archive", "orders"), ("public.orders", "public", "orders"));
        for (lines, blocked, unnamed) in [
            (&["archive.orders"][..], &[archive, orders][..], &["orders"][..]),
            (&["orders"], &[archive, orders], &["archive.orders"]),
            (&["orders"], &[archive, billing], &["archive.orders", "billing.orders"]),
            (&["orders", "billing.orders"], &[archive, billing], &[]),
            // As another database's search_path prints them.
            (&["orders", "archive.orders"], &[first, second], &[]),
        ] {
            let sql: String = lines.iter().map(|l| format!("-- blocks writes: {l}\n")).collect();
            assert_eq!(left(&sql, blocked, Postgres), unnamed, "{lines:?} for {blocked:?}");
        }
    }

    /// A file keeps what either replay saw of it, whichever of them ran further.
    #[test]
    fn a_change_keeps_what_either_replay_saw() {
        let held = |tables: &str| Watched {
            hazards: tables.split_whitespace().map(|t| Hazard { table: t.into(), what: format!("rewrites {t}") }).collect(),
            unknown: vec![Hazard { table: "u".into(), what: "may read u".into() }],
            ..Watched::default()
        };
        let of = |files: &[&str]| files.iter().map(|tables| held(tables)).collect::<Vec<_>>();
        for (one, other, both) in [
            (&["logs"][..], &["events"][..], &["logs events"][..]),
            (&["logs", "users"], &["events logs"], &["logs events", "users"]),
            (&["logs"], &["events", "users"], &["logs events", "users"]),
            (&[], &["events"], &["events"]),
            (&["events"], &[], &["events"]),
            (&[], &[], &[]),
        ] {
            let found = on_either(of(one), of(other));
            let tables: Vec<String> = found.iter().map(|w| w.hazards.iter().map(|h| h.table.as_str()).collect::<Vec<_>>().join(" ")).collect();
            assert_eq!(tables, both, "{one:?} and {other:?}");
            assert!(found.iter().all(|w| w.unknown.len() == 1), "{one:?} and {other:?}: each said once");
        }
    }

    #[test]
    fn leaves_a_plan_with_nothing_to_lock_alone() {
        assert_eq!(lock_safe(&plan(&["create table t (id int)", "alter table users add column bio text"]), &existing(&["users"])), None);
        // A new table has no rows to read.
        assert_eq!(lock_safe(&plan(&["create table t (id int)", "create index t_id on t (id)", "alter table t add constraint t_pos check (id > 0)"]), &existing(&["users"])), None);
    }

    #[test]
    fn validates_constraints_in_a_later_file() {
        let p = plan(&["alter table users add constraint n_pos check (n > 0)", "alter table posts add constraint posts_user_id_fkey foreign key (user_id) references users(id)"]);
        let at = existing(&["users", "posts"]);
        // By default (`strict_checks` on), split checks get a lock-free `do` pre-check at the top
        // of File 1; foreign keys do not.
        let files = lock_safe(&p, &at).unwrap();
        assert_eq!(
            files,
            vec![
                vec![
                    "do $$\nbegin\n  if exists (select 1 from users where not (n > 0)) then\n    raise exception 'existing rows in users violate check constraint \"n_pos\"'\n      using errcode = 'check_violation', table = 'users', constraint = 'n_pos';\n  end if;\nend $$".to_string(),
                    "alter table users add constraint n_pos check (n > 0) not valid".to_string(),
                    "alter table posts add constraint posts_user_id_fkey foreign key (user_id) references users(id) not valid".to_string(),
                ],
                vec!["alter table users validate constraint n_pos".to_string(), "alter table posts validate constraint posts_user_id_fkey".to_string()],
            ]
        );
        // With `strict_checks` off, no `do` pre-check is prepended.
        let files = lock_safe_with(&p, &at, false).unwrap();
        assert_eq!(
            files,
            vec![
                vec!["alter table users add constraint n_pos check (n > 0) not valid".to_string(), "alter table posts add constraint posts_user_id_fkey foreign key (user_id) references users(id) not valid".to_string()],
                vec!["alter table users validate constraint n_pos".to_string(), "alter table posts validate constraint posts_user_id_fkey".to_string()],
            ]
        );
    }

    #[test]
    fn proves_not_null_with_a_check_first() {
        let p = plan(&["alter table users alter column email set not null"]);
        let at = existing(&["users"]);
        let files = lock_safe(&p, &at).unwrap();
        assert_eq!(
            files,
            vec![
                vec![
                    "do $$\nbegin\n  if exists (select 1 from users where email is not distinct from null) then\n    raise exception 'existing rows in users have null values in column \"email\"'\n      using errcode = 'not_null_violation', table = 'users', column = 'email';\n  end if;\nend $$".to_string(),
                    "alter table users add constraint email_not_null check (email is distinct from null) not valid".to_string(),
                ],
                vec!["alter table users validate constraint email_not_null".to_string(), "alter table users alter column email set not null".to_string(), "alter table users drop constraint email_not_null".to_string()],
            ]
        );
        let files = lock_safe_with(&p, &at, false).unwrap();
        assert_eq!(
            files,
            vec![
                vec!["alter table users add constraint email_not_null check (email is distinct from null) not valid".to_string()],
                vec!["alter table users validate constraint email_not_null".to_string(), "alter table users alter column email set not null".to_string(), "alter table users drop constraint email_not_null".to_string()],
            ]
        );
    }

    #[test]
    fn validates_everything_before_any_column_is_made_not_null() {
        let files = lock_safe(&plan(&["alter table users alter column a set not null", "alter table users alter column b set not null"]), &existing(&["users"])).unwrap();
        assert_eq!(
            files[1],
            vec![
                "alter table users validate constraint a_not_null".to_string(),
                "alter table users validate constraint b_not_null".to_string(),
                "alter table users alter column a set not null".to_string(),
                "alter table users drop constraint a_not_null".to_string(),
                "alter table users alter column b set not null".to_string(),
                "alter table users drop constraint b_not_null".to_string(),
            ]
        );
    }

    #[test]
    fn proves_a_not_null_a_primary_key_needs_in_the_file_that_adds_it() {
        // Proven in the file after the key's index is built, ahead of the key.
        let files = lock_safe(&plan(&["alter table v alter column r set not null", "alter table v add constraint v_pkey primary key (r)"]), &existing(&["v"])).unwrap();
        assert_eq!(
            files,
            vec![
                strings(&[PRE_R, "alter table v add constraint r_not_null check (r is distinct from null) not valid"]),
                strings(&["create unique index concurrently v_pkey on v (r)"]),
                strings(&["alter table v validate constraint r_not_null", "alter table v alter column r set not null", "alter table v drop constraint r_not_null", "alter table v add constraint v_pkey primary key using index v_pkey"]),
            ]
        );
    }

    #[test]
    fn adds_a_named_not_null_not_valid_and_validates_it_later() {
        let files = lock_safe(&plan(&["alter table h add constraint h_a_named not null a no inherit"]), &existing(&["h"])).unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["do $$\nbegin\n  if exists (select 1 from only h where a is not distinct from null) then\n    raise exception 'existing rows in h have null values in column \"a\"'\n      using errcode = 'not_null_violation', table = 'h', column = 'a';\n  end if;\nend $$", "alter table h add constraint h_a_named not null a no inherit not valid"]),
                strings(&["alter table h validate constraint h_a_named"]),
            ]
        );
        // One a primary key needs is validated in the file that adds the key.
        let files = lock_safe_with(&plan(&["alter table z add constraint z_a_named not null a", "alter table z add constraint z_pkey primary key (a)"]), &existing(&["z"]), false).unwrap();
        assert_eq!(files[2], strings(&["alter table z validate constraint z_a_named", "alter table z add constraint z_pkey primary key using index z_pkey"]));
        // One an identity needs stays where it is.
        assert_eq!(lock_safe(&plan(&["alter table y add constraint y_id_named not null id", "alter table y alter column id add generated always as identity"]), &existing(&["y"])), None);
    }

    #[test]
    fn keeps_a_not_null_an_identity_or_a_parent_needs() {
        // An identity's file reads the column's highest value under its lock: refused rather than split.
        assert_eq!(lock_safe(&plan(&["alter table v alter column r set not null", "alter table v alter column r add generated always as identity"]), &existing(&["v"])), None);
        // A parent the table joins, which it may have left earlier in the plan.
        assert_eq!(lock_safe(&plan(&["alter table v no inherit p", "alter table v alter column r set not null", "alter table v inherit p"]), &existing(&["v", "p"])), None);
        // Another column's is still proven first, with its pre-check before any alter table.
        let files = lock_safe(&plan(&["alter table v alter column r set not null", "alter table v alter column r add generated always as identity", "alter table v alter column s set not null"]), &existing(&["v"])).unwrap();
        assert_eq!(files[0], strings(&[PRE_S, "alter table v alter column r set not null", "alter table v alter column r add generated always as identity", "alter table v add constraint s_not_null check (s is distinct from null) not valid"]));
    }

    const PRE_R: &str = "do $$\nbegin\n  if exists (select 1 from v where r is not distinct from null) then\n    raise exception 'existing rows in v have null values in column \"r\"'\n      using errcode = 'not_null_violation', table = 'v', column = 'r';\n  end if;\nend $$";
    const PRE_S: &str = "do $$\nbegin\n  if exists (select 1 from v where s is not distinct from null) then\n    raise exception 'existing rows in v have null values in column \"s\"'\n      using errcode = 'not_null_violation', table = 'v', column = 's';\n  end if;\nend $$";

    #[test]
    fn builds_indexes_concurrently_alone() {
        let files = lock_safe(&plan(&["alter table users add column code text", "-- the index", "create unique index users_code_key on users (code)", "alter table users add constraint users_email_key unique (email)", "comment on table users is 'x'"]), &existing(&["users"])).unwrap();
        assert_eq!(
            files,
            vec![
                vec!["alter table users add column code text".to_string()],
                vec!["-- the index".to_string(), "create unique index concurrently users_code_key on users (code)".to_string()],
                vec!["create unique index concurrently users_email_key on users (email)".to_string()],
                vec!["alter table users add constraint users_email_key unique using index users_email_key".to_string(), "comment on table users is 'x'".to_string()],
            ]
        );
    }

    #[test]
    fn reads_an_index_on_a_deeply_nested_expression() {
        let sum = vec!["n"; 3501].join(" + ");
        let index = format!("create index users_sum on users (({sum}))");
        let files = lock_safe(&plan(&[index.as_str(), "alter table users add constraint n_pos check (n > 0)"]), &existing(&["users"])).expect("a lock-safe plan");
        let all = files.concat();
        assert!(all.iter().any(|s| s.starts_with("create index concurrently users_sum")));
        assert!(all.iter().any(|s| s.contains("n_pos check (n > 0) not valid")));
    }

    #[test]
    fn repeats_session_settings_after_a_lone_file() {
        let files = lock_safe(&plan(&["set check_function_bodies = off", "create index i on users (n)", "create function f() returns int language sql as 'select 1'", "reset check_function_bodies"]), &existing(&["users"])).unwrap();
        assert_eq!(
            files,
            vec![
                vec!["create index concurrently i on users (n)".to_string()],
                vec!["set check_function_bodies = off".to_string(), "create function f() returns int language sql as 'select 1'".to_string(), "reset check_function_bodies".to_string()],
            ]
        );
    }

    #[test]
    fn resets_a_setting_a_file_leaves_in_force() {
        let files = lock_safe(&plan(&["set check_function_bodies = off", "create function f() returns int language sql as 'select 1'", "create index i on users (n)", "reset check_function_bodies"]), &existing(&["users"])).unwrap();
        assert_eq!(
            files,
            vec![
                vec!["set check_function_bodies = off".to_string(), "create function f() returns int language sql as 'select 1'".to_string(), "reset check_function_bodies".to_string()],
                vec!["create index concurrently i on users (n)".to_string()],
            ]
        );
    }

    #[test]
    fn builds_a_key_concurrently_alone() {
        let files = lock_safe(
            &plan(&["alter table teams add constraint teams_code_key unique nulls not distinct (code) include (name)", "alter table teams add constraint teams_pkey primary key (id)"]),
            &existing(&["teams"]),
        )
        .unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["create unique index concurrently teams_code_key on teams (code) include (name) nulls not distinct"]),
                strings(&["alter table teams add constraint teams_code_key unique using index teams_code_key"]),
                strings(&["create unique index concurrently teams_pkey on teams (id)"]),
                strings(&["alter table teams add constraint teams_pkey primary key using index teams_pkey"]),
            ]
        );
        // A deferrable key is added as it is: an index built first would check each row at once.
        for deferrable in ["alter table teams add constraint teams_name_key unique (name) deferrable", "alter table teams add constraint teams_pkey primary key (id) initially deferred"] {
            assert_eq!(lock_safe(&plan(&[deferrable]), &existing(&["teams"])), None, "{deferrable}");
        }
    }

    #[test]
    fn builds_an_index_on_a_materialized_view_concurrently() {
        let files = lock_safe(&plan(&["create index room_totals_total on room_totals (total desc)"]), &existing(&["room_totals"])).unwrap();
        assert_eq!(files, vec![strings(&["create index concurrently room_totals_total on room_totals (total desc)"])]);
        // One the plan makes again has no rows the plan reads under a lock.
        let remade = ["drop materialized view room_totals", "create materialized view room_totals as select 1 as total", "create index room_totals_total on room_totals (total desc)"];
        assert_eq!(lock_safe(&plan(&remade), &existing(&["room_totals"])), None);
    }

    #[test]
    fn builds_a_changed_index_before_dropping_the_old_one() {
        let at = existing(&["users"]).with_index("users_email_lower", "users", ' ');
        let files = lock_safe(&plan(&["drop index users_email_lower", "create unique index users_email_lower on users (lower(trim(email)))"]), &at).unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["create unique index concurrently users_email_lower_new on users (lower(trim(email)))"]),
                strings(&["drop index users_email_lower", "alter index users_email_lower_new rename to users_email_lower"]),
            ]
        );
        // A schema the table is named in is the index's.
        let at = existing(&["billing.invoices"]).with_index("billing.invoices_due", "billing.invoices", ' ');
        let files = lock_safe(&plan(&["drop index billing.invoices_due", "create index invoices_due on billing.invoices (due desc)"]), &at).unwrap();
        assert_eq!(files[1], strings(&["drop index billing.invoices_due", "alter index billing.invoices_due_new rename to invoices_due"]));
    }

    #[test]
    fn takes_a_temporary_name_no_relation_holds() {
        let at = existing(&["users", "users_n_new"]).with_index("users_n", "users", ' ');
        let files = lock_safe(&plan(&["drop index users_n", "create index users_n on users (n desc)"]), &at).unwrap();
        assert_eq!(files[0], strings(&["create index concurrently users_n_new2 on users (n desc)"]));
        // Cut to fit 63 bytes.
        let long = "i".repeat(63);
        let at = existing(&["users"]).with_index(&long, "users", ' ');
        let files = lock_safe(&plan(&[&format!("drop index {long}"), &format!("create index {long} on users (n desc)")]), &at).unwrap();
        assert_eq!(files[0], vec![format!("create index concurrently {}_new on users (n desc)", "i".repeat(59))]);
    }

    #[test]
    fn builds_a_changed_key_before_dropping_the_old_one() {
        let at = existing(&["invites"]).with_index("invites_email_team", "invites", 'u');
        let files = lock_safe(&plan(&["alter table invites drop constraint invites_email_team", "alter table invites add constraint invites_email_team unique (email, team_id)"]), &at).unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["create unique index concurrently invites_email_team_new on invites (email, team_id)"]),
                strings(&["alter table invites drop constraint invites_email_team", "alter table invites add constraint invites_email_team unique using index invites_email_team_new"]),
            ]
        );
        // Under another name, the old one goes once the new one is in place.
        let at = existing(&["t"]).with_index("t_org_email_key", "t", 'u');
        let files = lock_safe(&plan(&["alter table t drop constraint t_org_email_key", "alter table t add constraint t_email_key unique (email)"]), &at).unwrap();
        assert_eq!(files, vec![strings(&["create unique index concurrently t_email_key on t (email)"]), strings(&["alter table t drop constraint t_org_email_key", "alter table t add constraint t_email_key unique using index t_email_key"])]);
        // An index made a constraint, and a constraint made an index.
        let at = existing(&["t"]).with_index("t_n_key", "t", ' ');
        let files = lock_safe(&plan(&["drop index t_n_key", "alter table t add constraint t_n_key unique (n)"]), &at).unwrap();
        assert_eq!(files[1], strings(&["drop index t_n_key", "alter table t add constraint t_n_key unique using index t_n_key_new"]));
        let at = existing(&["t"]).with_index("t_n_key", "t", 'u');
        let files = lock_safe(&plan(&["alter table t drop constraint t_n_key", "create unique index t_n_key on t (n)"]), &at).unwrap();
        assert_eq!(files[1], strings(&["alter table t drop constraint t_n_key", "alter index t_n_key_new rename to t_n_key"]));
    }

    #[test]
    fn drops_a_replaced_index_once_its_tables_last_build_is_done() {
        let at = existing(&["t", "u"]).with_index("t_a", "t", ' ');
        let files = lock_safe(&plan(&["drop index t_a", "alter table t add column c int", "create index t_b on t (b)", "create index t_c on t (c)", "create index u_x on u (x)"]), &at).unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["alter table t add column c int"]),
                strings(&["create index concurrently t_b on t (b)"]),
                strings(&["create index concurrently t_c on t (c)"]),
                strings(&["drop index t_a"]),
                strings(&["create index concurrently u_x on u (x)"]),
            ]
        );
    }

    #[test]
    fn keeps_every_index_a_table_has_until_its_last_build() {
        // A name given to a new definition while the old one moves to another name.
        let at = existing(&["accounts"]).with_index("accounts_a", "accounts", ' ');
        let files = lock_safe(&plan(&["drop index accounts_a", "create unique index accounts_a on accounts (handle)", "create unique index accounts_z on accounts (email)"]), &at).unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["create unique index concurrently accounts_a_new on accounts (handle)"]),
                strings(&["create unique index concurrently accounts_z on accounts (email)"]),
                strings(&["drop index accounts_a", "alter index accounts_a_new rename to accounts_a"]),
            ]
        );
        // A primary key moved to another column, the old key column kept unique and referenced.
        let at = existing(&["posts", "comments"]).with_index("posts_pkey", "posts", 'p').with_foreign_key("comments", "comments_post_slug_fkey", &["post_slug"], "posts", &["slug"]);
        let files = lock_safe(
            &plan(&[
                "alter table comments drop constraint comments_post_slug_fkey",
                "alter table posts drop constraint posts_pkey",
                "alter table posts add constraint posts_pkey primary key (id)",
                "alter table posts add constraint posts_slug_key unique (slug)",
                "alter table comments add constraint comments_post_slug_fkey foreign key (post_slug) references posts(slug)",
            ]),
            &at,
        )
        .unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["create unique index concurrently posts_pkey_new on posts (id)"]),
                strings(&["create unique index concurrently posts_slug_key on posts (slug)"]),
                strings(&[
                    "alter table comments drop constraint comments_post_slug_fkey",
                    "alter table posts drop constraint posts_pkey",
                    "alter table posts add constraint posts_pkey primary key using index posts_pkey_new",
                    "alter table posts add constraint posts_slug_key unique using index posts_slug_key",
                    "alter table comments add constraint comments_post_slug_fkey foreign key (post_slug) references posts(slug) not valid",
                ]),
                strings(&["alter table comments validate constraint comments_post_slug_fkey"]),
            ]
        );
        // A primary key renamed: the new one is added once the old one is gone.
        let at = existing(&["users"]).with_index("users_pk", "users", 'p');
        let files = lock_safe(&plan(&["alter table users drop constraint users_pk", "alter table users add constraint users_pkey primary key (uid)", "create index users_email on users (email)"]), &at).unwrap();
        assert_eq!(files[2], strings(&["alter table users drop constraint users_pk", "alter table users add constraint users_pkey primary key using index users_pkey"]));
    }

    #[test]
    fn moves_what_names_a_swapped_index_after_the_swap() {
        let at = existing(&["t"]).with_index("t_a", "t", ' ').with_index("t_b", "t", ' ');
        let files = lock_safe(
            &plan(&["drop index t_b", "drop index t_a", "create index t_a on t (a, id)", "alter table t cluster on t_a", "comment on index t_a is 'hot'", "create unique index t_b on t (b) include (a)"]),
            &at,
        )
        .unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["create index concurrently t_a_new on t (a, id)"]),
                strings(&["create unique index concurrently t_b_new on t (b) include (a)"]),
                strings(&["drop index t_b", "drop index t_a", "alter index t_a_new rename to t_a", "alter index t_b_new rename to t_b", "alter table t cluster on t_a", "comment on index t_a is 'hot'"]),
            ]
        );
    }

    #[test]
    fn keeps_a_foreign_key_back_with_its_key() {
        let at = existing(&["t", "u", "tb"]).with_index("t_code_key", "t", 'u').with_foreign_key("u", "u_code_fkey", &["code"], "t", &["code"]);
        let files = lock_safe(
            &plan(&[
                "alter table u drop constraint u_code_fkey",
                "alter table t drop constraint t_code_key",
                "alter table t add constraint t_code_key unique (code) include (region)",
                "alter table tb add constraint tb_name_key unique (name)",
                "alter table u add constraint u_code_fkey foreign key (code) references t(code)",
            ]),
            &at,
        )
        .unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["create unique index concurrently t_code_key_new on t (code) include (region)"]),
                strings(&[
                    "alter table u drop constraint u_code_fkey",
                    "alter table t drop constraint t_code_key",
                    "alter table t add constraint t_code_key unique using index t_code_key_new",
                    "alter table u add constraint u_code_fkey foreign key (code) references t(code) not valid",
                ]),
                strings(&["create unique index concurrently tb_name_key on tb (name)"]),
                strings(&["alter table tb add constraint tb_name_key unique using index tb_name_key"]),
                strings(&["alter table u validate constraint u_code_fkey"]),
            ]
        );
    }

    #[test]
    fn keeps_a_renamed_foreign_key_or_one_on_a_partitioned_table_with_its_key() {
        // Added back under another name, it is still the one the key's swap drops and adds.
        let mut at = existing(&["parent", "child"]).with_index("parent_id_key", "parent", 'u').with_foreign_key("child", "child_fk_old", &["parent_id"], "parent", &["id"]);
        let files = lock_safe(
            &plan(&[
                "alter table child drop constraint child_fk_old",
                "alter table parent drop constraint parent_id_key",
                "alter table parent add constraint parent_pkey primary key (id)",
                "alter table child add constraint child_fk_new foreign key (parent_id) references parent(id)",
            ]),
            &at,
        )
        .unwrap();
        assert_eq!(
            files[1],
            strings(&[
                "alter table child drop constraint child_fk_old",
                "alter table parent drop constraint parent_id_key",
                "alter table parent add constraint parent_pkey primary key using index parent_pkey",
                "alter table child add constraint child_fk_new foreign key (parent_id) references parent(id) not valid",
            ])
        );
        // On a partitioned table, which builds nothing concurrently, it comes back as it was written.
        at.tables.remove("child");
        let files = lock_safe(
            &plan(&[
                "alter table child drop constraint child_fk_old",
                "alter table parent drop constraint parent_id_key",
                "alter table parent add constraint parent_pkey primary key (id)",
                "alter table child add constraint child_fk_old foreign key (parent_id) references parent(id)",
            ]),
            &at,
        )
        .unwrap();
        assert_eq!(files[1].last().map(String::as_str), Some("alter table child add constraint child_fk_old foreign key (parent_id) references parent(id)"));
        assert_eq!(files.len(), 2, "{files:?}");
    }

    #[test]
    fn leaves_another_foreign_key_to_the_same_table_where_it_is() {
        // Only the key's own foreign key rides its swap: another to the same table waits for the
        // key it references, made after.
        let at = existing(&["parent", "child"]).with_index("parent_id_key", "parent", 'u').with_foreign_key("child", "child_fk", &["parent_id"], "parent", &["id"]);
        let files = lock_safe(
            &plan(&[
                "alter table child drop constraint child_fk",
                "alter table parent drop constraint parent_id_key",
                "alter table parent add constraint aaa primary key (id)",
                "alter table parent add constraint zzz unique (alt) with (fillfactor = 80)",
                "alter table child add constraint child_fk foreign key (parent_id) references parent(id)",
                "alter table child add constraint child_alt_fk foreign key (parent_alt) references parent(alt)",
            ]),
            &at,
        )
        .unwrap();
        let all = files.concat();
        let at = |s: &str| all.iter().position(|l| l.starts_with(s)).unwrap_or_else(|| panic!("{s}: {all:?}"));
        assert!(!files[0].iter().any(|l| l.contains("drop constraint")), "{files:?}");
        assert!(at("alter table child drop constraint child_fk") < at("alter table parent drop constraint parent_id_key"));
        // The key with storage parameters is built concurrently too, last on its table, so the swap
        // waits for it, and the key's own foreign key comes back in that file.
        let swap = files.iter().find(|f| f.iter().any(|l| l.starts_with("alter table parent drop constraint parent_id_key"))).unwrap();
        assert!(swap.iter().any(|l| l.starts_with("alter table child add constraint child_fk ")), "{files:?}");
        assert!(at("alter table parent add constraint zzz") < at("alter table child add constraint child_alt_fk"));
    }

    #[test]
    fn keeps_a_composite_foreign_key_added_back_in_another_order_with_its_key() {
        let at = existing(&["parent", "child"]).with_index("parent_a_b_key", "parent", 'u').with_foreign_key("child", "child_fk", &["a", "b"], "parent", &["a", "b"]);
        let files = lock_safe(
            &plan(&[
                "alter table child drop constraint child_fk",
                "alter table parent drop constraint parent_a_b_key",
                "alter table parent add constraint parent_pkey primary key (a, b)",
                "create index parent_b on parent (b)",
                "alter table child add constraint child_fk foreign key (b, a) references parent(b, a)",
            ]),
            &at,
        )
        .unwrap();
        let swap = files.iter().find(|f| f.iter().any(|l| l.contains("drop constraint child_fk"))).unwrap_or_else(|| panic!("{files:?}"));
        assert!(swap.iter().any(|l| l.starts_with("alter table child add constraint child_fk foreign key (b, a)")), "{files:?}");
        assert!(files.iter().position(|f| f == swap) > files.iter().position(|f| f.iter().any(|l| l.contains("concurrently parent_b"))), "{files:?}");
    }

    #[test]
    fn moves_a_foreign_key_named_as_the_new_key_with_it() {
        // A foreign key and the key it references may share a name: they are on different tables.
        let at = existing(&["cases", "case_notes"]).with_index("cases_id_key", "cases", 'u').with_foreign_key("case_notes", "cases_pkey", &["case_id"], "cases", &["id"]);
        let files = lock_safe(
            &plan(&[
                "alter table case_notes drop constraint cases_pkey",
                "alter table cases drop constraint cases_id_key",
                "alter table cases add constraint cases_pkey primary key (id)",
                "alter table case_notes add constraint cases_pkey foreign key (case_id) references cases(id)",
            ]),
            &at,
        )
        .unwrap();
        assert_eq!(files[0], strings(&["create unique index concurrently cases_pkey on cases (id)"]), "{files:?}");
        assert_eq!(files[1][0], "alter table case_notes drop constraint cases_pkey", "{files:?}");
    }

    #[test]
    fn takes_a_temporary_name_nothing_the_plan_makes_holds() {
        let at = existing(&["t"]).with_index("t_a", "t", ' ');
        let files = lock_safe(&plan(&["drop index t_a", "create sequence t_a_new", "create index t_a on t (a, b)"]), &at).unwrap();
        assert_eq!(files[1], strings(&["create index concurrently t_a_new2 on t (a, b)"]));
        let files = lock_safe(&plan(&["drop index t_a", "alter table t add constraint t_a_new unique (b)", "create index t_a on t (a, b)"]), &at).unwrap();
        assert!(files.concat().contains(&"create index concurrently t_a_new2 on t (a, b)".to_string()), "{files:?}");
        // A comment where the name stands.
        let files = lock_safe(&plan(&["drop index t_a", "create index /* hot path */ t_a on t (a, b)"]), &at).unwrap();
        assert_eq!(files[0], strings(&["create index concurrently /* hot path */ t_a_new on t (a, b)"]));
    }

    #[test]
    fn drops_an_exclusion_constraint_where_the_plan_has_it() {
        let at = existing(&["bookings"]).with_index("bookings_excl", "bookings", 'x');
        let files = lock_safe(&plan(&["alter table bookings drop constraint bookings_excl", "alter table bookings add constraint bookings_excl exclude using gist (room with =)", "create index bookings_room on bookings (room)"]), &at).unwrap();
        assert_eq!(files[0], strings(&["alter table bookings drop constraint bookings_excl", "alter table bookings add constraint bookings_excl exclude using gist (room with =)"]));
    }

    #[test]
    fn drops_first_where_a_statement_between_changes_the_table() {
        // A column dropped or retyped may take the old index with it, or build it again.
        let at = existing(&["t"]).with_index("t_a", "t", ' ');
        for between in ["alter table t drop column n", "alter table t alter column n type bigint", "alter table t rename to t2"] {
            let files = lock_safe(&plan(&["drop index t_a", between, "create index t_a on t (m)"]), &at).unwrap();
            assert_eq!(files, vec![strings(&["drop index t_a", between]), strings(&["create index concurrently t_a on t (m)"])], "{between}");
        }
        // As the shape that drops first writes it.
        let files = lock_safe_dropping_first(&plan(&["drop index t_a", "create index t_a on t (m)"]), &at).unwrap();
        assert_eq!(files, vec![strings(&["drop index t_a"]), strings(&["create index concurrently t_a on t (m)"])]);
    }

    #[test]
    fn builds_a_unique_index_again_where_its_drop_cannot_wait() {
        // A partial unique index dropped around its column's change of type comes back in the same
        // transaction, so the table never takes a row it refuses.
        let at = existing(&["jobs"]).with_unique_index("jobs_one_queued", "jobs");
        let statements = ["drop index jobs_one_queued", "alter table jobs alter column status type text", "drop type job_status", "create unique index jobs_one_queued on jobs (user_id) where (status = 'queued')"];
        assert_eq!(lock_safe(&plan(&statements), &at), None);
        assert_eq!(lock_safe_dropping_first(&plan(&statements), &at), None);
        // A unique constraint, and a primary key, the same way.
        let at = existing(&["t"]).with_index("t_code_key", "t", 'u').with_index("t_pkey", "t", 'p');
        for (drop, add) in [("alter table t drop constraint t_code_key", "alter table t add constraint t_code_key unique (code)"), ("alter table t drop constraint t_pkey", "alter table t add constraint t_pkey primary key (code)")] {
            assert_eq!(lock_safe(&plan(&[drop, "alter table t alter column code type bigint", add]), &at), None, "{add}");
        }
        // Built first where nothing between needs it gone, as before.
        let files = lock_safe(&plan(&["drop index jobs_one_queued", "create unique index jobs_one_queued on jobs (user_id)"]), &existing(&["jobs"]).with_unique_index("jobs_one_queued", "jobs")).unwrap();
        assert_eq!(files[0], strings(&["create unique index concurrently jobs_one_queued_new on jobs (user_id)"]));
    }

    #[test]
    fn builds_what_lies_between_a_unique_index_and_its_drop_in_place() {
        // A build between would end the file before the unique index comes back: it is built in the
        // same transaction too, and what comes after is still built concurrently.
        let at = existing(&["t", "u"]).with_unique_index("t_a", "t").with_index("t_b", "t", ' ');
        let statements = ["drop index t_a", "drop index t_b", "alter table t alter column n type text", "create index t_b on t (m) where (n = 'x')", "create unique index t_a on t (m) where (n = 'y')", "create index u_x on u (x)"];
        assert_eq!(lock_safe(&plan(&statements), &at).unwrap(), vec![strings(&statements[..5]), strings(&["create index concurrently u_x on u (x)"])]);
        // A key the plan keeps as it writes it, built after another table's index, the same way.
        let at = existing(&["t", "u"]).with_index("t_k", "t", 'u');
        let statements = ["alter table t drop constraint t_k", "alter table t alter column code type bigint", "create index u_x on u (x)", "alter table t add constraint t_k unique (code) deferrable"];
        assert_eq!(lock_safe(&plan(&statements), &at), None);
        assert_eq!(lock_safe_dropping_first(&plan(&statements), &at), None);
        // A key renamed with its column, as Postgres names an unnamed one; a comment on it after is
        // no rebuild.
        let at = existing(&["t", "u"]).with_index("t_a_key", "t", 'u');
        let statements = ["alter table t drop constraint t_a_key", "alter table t rename column a to x", "alter table t alter column x type bigint", "create index u_x on u (x)", "alter table t add constraint t_x_key unique (x)", "comment on index t_x_key is 'x'", "create index u_y on u (y)"];
        for files in [lock_safe(&plan(&statements), &at), lock_safe_dropping_first(&plan(&statements), &at)] {
            assert_eq!(files.unwrap(), vec![strings(&statements[..6]), strings(&["create index concurrently u_y on u (y)"])]);
        }
        // An index of one name in two schemas, each matched on its own table.
        let at = existing(&["a.jobs", "b.jobs"]).with_unique_index("a.jobs_q", "a.jobs").with_unique_index("b.jobs_q", "b.jobs");
        let statements = ["drop index a.jobs_q", "drop index b.jobs_q", "alter table a.jobs alter column s type text", "alter table b.jobs alter column s type text", "create unique index jobs_q on a.jobs (u) where (s = 'q')", "create unique index jobs_q on b.jobs (u) where (s = 'q')"];
        assert_eq!(lock_safe(&plan(&statements), &at), None);
        // A partitioned table's, built on each partition before the parent's.
        let mut at = existing(&["p_1"]);
        at.relations.insert("p".to_string(), "p".to_string());
        let at = at.with_unique_index("p_k", "p");
        let statements = ["drop index p_k", "alter table p alter column s type text", "create unique index p_1_k on p_1 (u, s)", "create unique index p_k on p (u, s)"];
        assert_eq!(lock_safe(&plan(&statements), &at), None);
        // Made `on only`: nothing after it is built concurrently, through every partition's attach.
        let statements = ["drop index p_k", "alter table p alter column s type text", "create unique index p_k on only p (u, s)", "create unique index q_k on p (u, w)", "create unique index p_1_k on p_1 (u, s)", "alter index p_k attach partition p_1_k"];
        assert_eq!(lock_safe(&plan(&statements), &at), None);
        let at = existing(&["t", "u"]).with_unique_index("t_a", "t").with_index("t_b", "t", ' ');
        // A unique index replacing one that refused nothing is built concurrently, as a new one is.
        let files = lock_safe(&plan(&["drop index t_b", "alter table t alter column n type text", "create unique index t_b on t (m)"]), &at).unwrap();
        assert_eq!(files, vec![strings(&["drop index t_b", "alter table t alter column n type text"]), strings(&["create unique index concurrently t_b on t (m)"])]);
    }

    #[test]
    fn builds_first_around_a_column_renamed_under_the_index() {
        let at = existing(&["posts"]).with_index("posts_pkey", "posts", 'p');
        let files = lock_safe(
            &plan(&[
                "alter table posts drop constraint posts_pkey",
                "alter table posts rename column pid to post_id",
                "alter table posts rename constraint posts_pid_not_null to posts_post_id_not_null",
                "alter table posts add constraint posts_pkey primary key (post_id)",
            ]),
            &at,
        )
        .unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["alter table posts rename column pid to post_id", "alter table posts rename constraint posts_pid_not_null to posts_post_id_not_null"]),
                strings(&["create unique index concurrently posts_pkey_new on posts (post_id)"]),
                strings(&["alter table posts drop constraint posts_pkey", "alter table posts add constraint posts_pkey primary key using index posts_pkey_new"]),
            ]
        );
        // A constraint renamed to the name the drop takes is no longer the one it dropped.
        let files = lock_safe(&plan(&["alter table posts drop constraint posts_pkey", "alter table posts rename constraint posts_old to posts_pkey", "create index posts_pkey on posts (n)"]), &at).unwrap();
        assert_eq!(files[0], strings(&["alter table posts drop constraint posts_pkey", "alter table posts rename constraint posts_old to posts_pkey"]));
    }

    #[test]
    fn drops_a_foreign_key_on_a_replaced_key_with_it() {
        let at = existing(&["t", "u"]).with_index("t_code_key", "t", 'u').with_foreign_key("u", "u_code_fkey", &["code"], "t", &["code"]);
        let files = lock_safe(
            &plan(&[
                "alter table u drop constraint u_code_fkey",
                "alter table t drop constraint t_code_key",
                "alter table t add constraint t_code_key unique nulls not distinct (code)",
                "alter table u add constraint u_code_fkey foreign key (code) references t(code)",
            ]),
            &at,
        )
        .unwrap();
        assert_eq!(
            files,
            vec![
                strings(&["create unique index concurrently t_code_key_new on t (code) nulls not distinct"]),
                strings(&[
                    "alter table u drop constraint u_code_fkey",
                    "alter table t drop constraint t_code_key",
                    "alter table t add constraint t_code_key unique using index t_code_key_new",
                    "alter table u add constraint u_code_fkey foreign key (code) references t(code) not valid",
                ]),
                strings(&["alter table u validate constraint u_code_fkey"]),
            ]
        );
    }

    #[test]
    fn builds_a_key_with_its_storage_parameters_and_tablespace() {
        let files = lock_safe(&plan(&["alter table users add constraint k unique (email) with (fillfactor = 70, deduplicate_items = off) using index tablespace fast"]), &existing(&["users"])).unwrap();
        assert_eq!(files, vec![strings(&["create unique index concurrently k on users (email) with (fillfactor = 70, deduplicate_items = off) tablespace fast"]), strings(&["alter table users add constraint k unique using index k"])]);
        let files = lock_safe(&plan(&["alter table users add constraint users_pkey primary key (id) with (fillfactor=90)"]), &existing(&["users"])).unwrap();
        assert_eq!(files[0], strings(&["create unique index concurrently users_pkey on users (id) with (fillfactor = 90)"]));
    }

    #[test]
    fn keeps_what_has_no_lock_safe_shape() {
        // A deferrable key, whose index would check each row before the key defers it.
        assert_eq!(lock_safe(&plan(&["alter table users add constraint k unique (email) deferrable"]), &existing(&["users"])), None);
        // Already not valid, or already concurrent.
        assert_eq!(lock_safe(&plan(&["alter table users add constraint c check (n > 0) not valid", "create index concurrently i on users (n)"]), &existing(&["users"])), None);
        // Qualified names match the table's qualified name.
        assert!(lock_safe(&plan(&["create index i on billing.invoices (n)"]), &existing(&["billing.invoices"])).is_some());
    }

    #[test]
    fn reads_whether_an_option_is_on() {
        let concurrently = |sql: &str| match parsed(sql) {
            Some(N::ReindexStmt(r)) => r.params.iter().any(|p| matches!(&p.node, Some(N::DefElem(d)) if d.defname == "concurrently" && option_on(d))),
            _ => panic!("{sql}"),
        };
        assert!(concurrently("reindex index concurrently users_n"));
        assert!(concurrently("reindex (concurrently) index users_n"));
        assert!(concurrently("reindex (concurrently true) table users"));
        assert!(!concurrently("reindex (concurrently false) index users_n"));
        assert!(!concurrently("reindex (concurrently off) table users"));
        assert!(!concurrently("reindex (concurrently 0) index users_n"));
        assert!(!concurrently("reindex index users_n"));
    }

    #[test]
    fn not_null_check_names_fit() {
        let long = "c".repeat(70);
        assert!(not_null_check(&long).len() <= 63);
        assert_eq!(not_null_check("email"), "email_not_null");
    }

    #[test]
    fn spots_unvalidated_checks_on_existing_tables() {
        let at = existing(&["users", "billing.invoices"]);
        // Split check (add not valid in file 1, validate in file 2) and Postgres 18 not null.
        assert!(has_unvalidated_check(&["alter table users add constraint c check (n > 0) not valid;".into(), "alter table users validate constraint c;".into()], &at));
        assert!(has_unvalidated_check(&["alter table users drop constraint c;\nalter table users add constraint c check (n > 0) not valid;".into(), "alter table users validate constraint c;".into()], &at));
        assert!(has_unvalidated_check(&["alter table billing.invoices add constraint inv_n_nn not null n not valid;".into(), "alter table billing.invoices validate constraint inv_n_nn;".into()], &at));
        // Single-file plans (no separate validation file, or validated in the same transaction) don't trigger it.
        assert!(!has_unvalidated_check(&["alter table users add constraint c check (n > 0) not valid;".into()], &at));
        assert!(!has_unvalidated_check(&["alter table users add constraint c check (n > 0) not valid;\nalter table users validate constraint c;".into()], &at));
        // Validated checks, foreign keys, indexes, new tables and dropped-and-recreated tables don't trigger it.
        assert!(!has_unvalidated_check(&["alter table users add constraint c check (n > 0);".into(), "select 1;".into()], &at));
        assert!(!has_unvalidated_check(&["alter table users add constraint fk foreign key (team_id) references teams(id) not valid;".into(), "alter table users validate constraint fk;".into()], &at));
        assert!(!has_unvalidated_check(&["create index concurrently users_n_idx on users (n);".into(), "select 1;".into()], &at));
        assert!(!has_unvalidated_check(&["create table fresh (id int); alter table fresh add constraint c check (id > 0) not valid;".into(), "alter table fresh validate constraint c;".into()], &at));
        assert!(!has_unvalidated_check(&["drop table users; create table users (id int); alter table users add constraint c check (id > 0) not valid;".into(), "alter table users validate constraint c;".into()], &at));
        // A split check guarded by Reylo's `do` pre-check in the same file is not flagged.
        let guarded = lock_safe(&plan(&["alter table users add constraint c check (n > 0)"]), &at).unwrap();
        let guarded_texts = file_texts(&plan(&["alter table users add constraint c check (n > 0)"]), &guarded);
        assert!(!has_unvalidated_check(&guarded_texts, &at));
        let guarded_nn = lock_safe(&plan(&["alter table users alter column n set not null"]), &at).unwrap();
        let guarded_nn_texts = file_texts(&plan(&["alter table users alter column n set not null"]), &guarded_nn);
        assert!(!has_unvalidated_check(&guarded_nn_texts, &at));
        // A pre-check in another schema (`other.users`) does NOT guard `users`.
        let wrong_schema = "do $$\nbegin\n  if exists (select 1 from other.users where not (n > 0)) then\n    raise exception 'x' using errcode = 'check_violation', schema = 'other', table = 'users', constraint = 'c';\n  end if;\nend $$;\nalter table users add constraint c check (n > 0) not valid;";
        assert!(has_unvalidated_check(&[wrong_schema.into(), "alter table users validate constraint c;".into()], &at));
    }

    #[test]
    fn strict_check_prechecks_handle_edge_cases_and_tainted_files() {
        let at = existing(&["users", "billing.invoices", "parent", "child"]);
        // Modified check: pre-check sits BEFORE `drop constraint`, so bad rows keep the old check.
        let files = lock_safe(&plan(&["alter table users drop constraint n_pos", "alter table users add constraint n_pos check (n > 10)"]), &at).unwrap();
        assert!(files[0][0].starts_with("do $$") && files[0][1] == "alter table users drop constraint n_pos", "{files:?}");
        // Leading comment attached to the first statement stays with that statement, below the pre-check.
        let files = lock_safe(&plan(&["-- drop old", "alter table users drop constraint n_pos", "alter table users add constraint n_pos check (n > 10)"]), &at).unwrap();
        assert!(files[0][0].starts_with("do $$") && files[0][1] == "-- drop old" && files[0][2] == "alter table users drop constraint n_pos", "{files:?}");
        // `no inherit` queries `only <table>`.
        let files = lock_safe(&plan(&["alter table users add constraint n_pos check (n > 0) no inherit"]), &at).unwrap();
        assert!(files[0][0].contains("select 1 from only users where not (n > 0)"), "{files:?}");
        // Dollar-quote collision (`$$` in expr) and `%` in constraint name.
        let files = lock_safe(&plan(&["alter table billing.invoices add constraint \"rate%check\" check (tag <> '$$')"]), &at).unwrap();
        assert!(files[0][0].starts_with("do $reylo$") && files[0][0].contains("rate%%check") && files[0][0].contains("schema = 'billing', table = 'invoices', constraint = 'rate%check'"), "{files:?}");
        assert!(crate::sql::parse_check_precheck(&files[0][0]).is_some(), "{}", files[0][0]);
        // Trailing `--` comment inside check expression stays on its own line before `)`.
        let files = lock_safe(&plan(&["alter table users add constraint n_pos check (\n  n > 0 -- positive\n)"]), &at).unwrap();
        assert!(files[0][0].contains("where not (n > 0 -- positive\n)"), "{files:?}");
        assert!(crate::sql::parse_check_precheck(&files[0][0]).is_some(), "{}", files[0][0]);
        // Column named `found` emits `#variable_conflict use_column` to avoid PL/pgSQL's implicit `FOUND`.
        let files = lock_safe(&plan(&["alter table users add constraint found_ok check (found)"]), &at).unwrap();
        assert!(files[0][0].contains("#variable_conflict use_column\nbegin"), "{files:?}");
        assert!(crate::sql::parse_check_precheck(&files[0][0]).is_some(), "{}", files[0][0]);
        let files = lock_safe(&plan(&["alter table users alter column found set not null"]), &at).unwrap();
        assert!(files[0][0].contains("#variable_conflict use_column\nbegin"), "{files:?}");
        assert!(crate::sql::parse_check_precheck(&files[0][0]).is_some(), "{}", files[0][0]);
        // Tables with `force row level security` and checks calling volatile user functions skip pre-checks.
        let mut rls = existing(&["users"]);
        rls.force_rls.insert("users".into());
        let files = lock_safe(&plan(&["alter table users add constraint n_pos check (n > 0)"]), &rls).unwrap();
        assert!(!files[0].iter().any(|s| s.starts_with("do ")), "{files:?}");
        let mut vol = existing(&["users"]);
        vol.volatile_functions.insert("audit_row".into());
        let files = lock_safe(&plan(&["alter table users add constraint n_pos check (audit_row(n))"]), &vol).unwrap();
        assert!(!files[0].iter().any(|s| s.starts_with("do ")), "{files:?}");
        // Skips pre-check when the same file adds/retypes/renames a column, changes inheritance on parent,
        // renames a composite attribute, changes search_path/schema, or creates a function/sequence.
        for tainted in [
            vec!["alter table users add column score int default 0", "alter table users add constraint score_pos check (score > 0)"],
            vec!["alter table users alter column n type bigint", "alter table users add constraint n_pos check (n > 0)"],
            vec!["alter table users rename column old_n to n", "alter table users alter column n set not null"],
            vec!["create function f() returns int language sql immutable as 'select 1'", "alter table users add constraint n_pos check (n > f())"],
            vec!["create sequence check_seq", "alter table users add constraint n_pos check (n >= nextval('check_seq'::regclass))"],
            vec!["alter table users add constraint n_pos check (n >= nextval('check_seq'::regclass))"],
            vec!["alter table users add constraint n_pos check (n >= currval('check_seq'::regclass))"],
            vec!["alter table child no inherit parent", "alter table parent add constraint c check (n > 0)"],
            vec!["alter table child inherit parent", "alter table parent add constraint c check (n > 0)"],
            vec!["alter type addr rename attribute zip to postal_code", "alter table users add constraint c check ((address).postal_code <> '')"],
            vec!["alter schema old_s rename to new_s", "alter table users alter column n set not null"],
            vec!["set search_path = other", "alter table users alter column n set not null"],
        ] {
            let files = lock_safe(&plan(&tainted), &at).unwrap();
            assert!(!files[0].iter().any(|s| s.starts_with("do ")), "should skip pre-check for {tainted:?}: {files:?}");
        }
    }
}
