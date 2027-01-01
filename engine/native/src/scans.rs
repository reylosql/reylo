//! The tables a statement reads every row of where an index could narrow the read: the database's
//! own plan of the statement, read for a table it scans whole to filter, or to join to rows another
//! table narrows. Nothing here runs the statement, and the plan needs no rows in the tables, so it
//! reads the same on an empty development database as on a full one.
//!
//! A plan's shape alone doesn't say that an index is missing: the planner also reads a table whole
//! where it judges that cheaper, as it hashes a join over a whole index or keeps a generic plan for
//! an optional filter. So each table a plan reads whole is a candidate, kept only where the catalog
//! confirms it: the condition compares a column of the table in a way an index serves, and no usable
//! index starts with such a column. A condition no index could serve (`status <> :s`) is no
//! finding either.
//!
//! Each database's plan says it its own way, so each is read by its own function here, over the
//! plan as its server wrote it, and each session runs its database's `explain`
//! ([`crate::postgres::Session::scans`] and its siblings). An `order by` no index serves is not
//! reported: Postgres plans a sort above an index scan that already returns the rows in order, so
//! its plan doesn't say reliably whether an index could serve one.

use serde_json::Value;
use std::collections::HashMap;

/// A table the statement reads every row of, and the condition no index serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scan {
    /// The table, as the plan names it: a partition's, its partitioned table.
    pub table: String,
    /// The name the statement gives the table, where the plan says it and it differs from the
    /// table's (Postgres, MySQL).
    pub alias: Option<String>,
    /// Whether the condition joins the table to another, rather than filtering its own rows.
    pub join: bool,
    /// The condition, as the database writes it, with each parameter as the statement writes it
    /// (Postgres); none where the plan holds no text of it.
    pub condition: Option<String>,
    /// The table's columns the condition reads, where the plan names them and not the condition
    /// (SQLite, MySQL).
    pub columns: Vec<String>,
}

impl Scan {
    /// What the scan says, naming the database as `database` (`Postgres`): "Postgres reads every
    /// row of calls: no index serves its filter status = :status".
    pub fn message(&self, database: &str) -> String {
        let what = if self.join { "its join on" } else { "its filter" };
        let on = match (&self.condition, self.columns.as_slice()) {
            (Some(condition), _) => format!("{what} {condition}"),
            (None, []) => what.trim_end_matches(" on").to_string(),
            (None, columns) if self.join => format!("{what} {}", columns.join(", ")),
            (None, columns) => format!("{what} on {}", columns.join(", ")),
        };
        format!("{database} reads every row of {}: no index serves {on}", self.table)
    }

    /// The name the statement reads the table by: its alias, or its own name.
    pub fn named(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.table)
    }
}

/// What the plan of one statement says: each table it reads whole, and where and why the database
/// stopped planning it short of its end, where it did (MySQL, at a key lookup that found no row),
/// in words that follow "stopped planning <file>".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Planned {
    pub scans: Vec<Scan>,
    pub unchecked: Option<String>,
    /// Each read of a table the plan makes ([`crate::reads`]), where it was asked for and the plan
    /// was read: none is no word on them, where an empty list is a statement that reads no table.
    pub reads: Option<Vec<reylo_engine_core::types::TableRead>>,
}

/// The CLI also checks the reads a write makes through a foreign key. Keep that evidence
/// separate from the plan and catalogs a Rust host constructs and matches exhaustively.
#[doc(hidden)]
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub scan: Scan,
    /// The table the statement writes, where the scan checks a foreign key to it.
    pub foreign_key: Option<String>,
}

impl Finding {
    pub fn message(&self, database: &str) -> String {
        match &self.foreign_key {
            Some(parent) => format!("{database} reads every row of {}: no index serves its foreign key to {parent} on {}", self.scan.table, self.scan.columns.join(", ")),
            None => self.scan.message(database),
        }
    }
}

impl From<Scan> for Finding {
    fn from(scan: Scan) -> Self {
        Finding { scan, foreign_key: None }
    }
}

#[doc(hidden)]
#[non_exhaustive]
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub scans: Vec<Finding>,
    pub unchecked: Option<String>,
    pub reads: Option<Vec<reylo_engine_core::types::TableRead>>,
}

impl From<Planned> for Report {
    fn from(plan: Planned) -> Self {
        Report { scans: plan.scans.into_iter().map(Finding::from).collect(), unchecked: plan.unchecked, reads: plan.reads }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Statement,
    WithKeys,
}

impl Report {
    /// A plan requested with `Scope::Statement` never planned a separate key check.
    #[cfg(any(feature = "postgres", feature = "sqlite"))]
    pub(crate) fn into_plan(self) -> Planned {
        debug_assert!(self.scans.iter().all(|finding| finding.foreign_key.is_none()));
        Planned { scans: self.scans.into_iter().map(|finding| finding.scan).collect(), unchecked: self.unchecked, reads: self.reads }
    }

    pub fn note(&self, analysis: &mut reylo_engine_core::api::Analysis, database: &str) {
        notes(analysis, self.scans.iter().map(|finding| finding.message(database)));
    }
}

/// Adds each scan to the analysis's notes, which the type check shows in the query's hover and
/// which fail nothing: the type check has no level below an error. A statement with a diagnostic
/// is left as it is.
pub fn note(analysis: &mut reylo_engine_core::api::Analysis, scans: &[Scan], database: &str) {
    notes(analysis, scans.iter().map(|scan| scan.message(database)));
}

fn notes(analysis: &mut reylo_engine_core::api::Analysis, messages: impl Iterator<Item = String>) {
    if !analysis.diagnostics.is_empty() {
        return;
    }
    for message in messages {
        let note = format!("{message}.");
        if !analysis.notes.contains(&note) {
            analysis.notes.push(note);
        }
    }
}

/// Whether a plan's reads are every read the statement makes: not beside tables the analysis can't
/// name, where code it doesn't read may read them too, nor where a foreign key's action changes rows
/// no read reaches. Only then do they go into its capabilities, and never into `reylo/.cache/`: a
/// plan turns on more than a schema's fingerprint covers, as whether a table's row-level security is
/// on, the role's own rights and the tables' statistics.
pub fn reads_all(analysis: &reylo_engine_core::api::Analysis) -> bool {
    analysis.diagnostics.is_empty() && !analysis.foreign_key_writes && analysis.capabilities.as_ref().is_some_and(|c| !c.tables_unknown())
}

/// Whether `text` is an advisory sequential-scan note written by [`note`].
pub fn is_note(text: &str) -> bool {
    let Some((database, rest)) = text.split_once(" reads every row of ") else {
        return false;
    };
    matches!(database, "Postgres" | "MySQL" | "SQLite") && rest.contains(": no index serves ") && rest.ends_with('.')
}

/// Keeps one of each scan, in the order the plan gave them: a table the plan reads twice by one
/// condition (a partition each, or a subquery planned twice) is one finding.
fn distinct(scans: Vec<Scan>) -> Vec<Scan> {
    let mut out: Vec<Scan> = Vec::new();
    for scan in scans {
        if !out.contains(&scan) {
            out.push(scan);
        }
    }
    out
}

/// What a Postgres plan's tables are, from the catalog: each relation's partitioned table; the
/// first column of each index on it that serves a filter on that column, a valid btree index over
/// every row (not a partial one, a hash or a GIN index); and the first column of every index by its
/// name. A key is a schema and a name; an index on an expression has no first column.
#[derive(Clone, Debug, Default)]
pub struct PgCatalog {
    pub roots: HashMap<(String, String), (String, String)>,
    pub leading: HashMap<(String, String), Vec<String>>,
    pub index_leading: HashMap<(String, String), String>,
    /// The columns, by schema, relation and name, whose type is text already, so that a cast of
    /// one to `text` still reads through its index.
    pub textual: std::collections::HashSet<(String, String, String)>,
    /// The predicate of each partial index, by its table's schema and its name, as Postgres
    /// writes it: a scan through one reads only rows that meet it, and its plan leaves it unsaid.
    pub predicates: HashMap<(String, String), String>,
}

impl PgCatalog {
    /// Adds the catalog `other` holds of other relations.
    pub fn extend(&mut self, other: PgCatalog) {
        self.roots.extend(other.roots);
        self.leading.extend(other.leading);
        self.index_leading.extend(other.index_leading);
        self.textual.extend(other.textual);
        self.predicates.extend(other.predicates);
    }
}

/// The relations a Postgres plan reads, by schema and name, which [`PgCatalog`] is read for.
pub fn postgres_relations(plan: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    fn walk(node: &Value, out: &mut Vec<(String, String)>) {
        if let (Some(schema), Some(name)) = (node["Schema"].as_str(), node["Relation Name"].as_str()) {
            let key = (schema.to_string(), name.to_string());
            if !out.contains(&key) {
                out.push(key);
            }
        }
        for child in node["Plans"].as_array().map(Vec::as_slice).unwrap_or_default() {
            walk(child, out);
        }
    }
    walk(plan.get(0).and_then(|p| p.get("Plan")).unwrap_or(plan), &mut out);
    out
}

/// A table a Postgres plan writes rows of, by schema and name, and whether it may delete them and
/// whether it may change their columns: what decides which foreign keys referring to it the write
/// checks ([`crate::postgres`] reads them from the catalog).
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(any(feature = "postgres", test))]
pub(crate) struct PgWrite {
    pub schema: String,
    pub name: String,
    pub deletes: bool,
    pub updates: bool,
    /// Whether its updates may set any column, where the statement's text sets none: a rule's.
    pub any: bool,
}

/// The tables a Postgres plan writes ([`PgWrite`]): each `ModifyTable` node's, a partition it
/// names among its targets included, wherever it stands, a WITH query's and a rule's too. A node
/// says whether it deletes or updates, an `INSERT` updating only through its `ON CONFLICT DO
/// UPDATE`, but a `MERGE`'s says neither: `deletes` and `updates` say whether the statement's text
/// has a `MERGE` action that does. An update the text holds none of, as a rule's, sets columns
/// the text doesn't name (`any`).
#[cfg(any(feature = "postgres", test))]
pub(crate) fn postgres_writes(plan: &Value, deletes: bool, updates: bool) -> Vec<PgWrite> {
    let mut out: Vec<PgWrite> = Vec::new();
    fn walk(node: &Value, deletes: bool, updates: bool, out: &mut Vec<PgWrite>) {
        if node["Node Type"] == "ModifyTable" {
            let operation = node["Operation"].as_str().unwrap_or_default();
            let d = operation == "Delete" || deletes && operation == "Merge";
            let u = operation == "Update" || updates && operation == "Merge" || operation == "Insert" && node["Conflict Resolution"] == "UPDATE";
            let any = u && !updates;
            let targets = node["Target Tables"].as_array().map(Vec::as_slice).unwrap_or_default();
            for table in std::iter::once(node).chain(targets).filter(|_| d || u) {
                if let (Some(schema), Some(name)) = (table["Schema"].as_str(), table["Relation Name"].as_str()) {
                    match out.iter_mut().find(|w| w.schema == schema && w.name == name) {
                        Some(w) => (w.deletes, w.updates, w.any) = (w.deletes || d, w.updates || u, w.any || any),
                        None => out.push(PgWrite { schema: schema.to_string(), name: name.to_string(), deletes: d, updates: u, any }),
                    }
                }
            }
        }
        for child in node["Plans"].as_array().map(Vec::as_slice).unwrap_or_default() {
            walk(child, deletes, updates, out);
        }
    }
    // A rule's statements are planned beside the statement's own, each a plan of its own.
    for entry in plan.as_array().map(Vec::as_slice).unwrap_or(std::slice::from_ref(plan)) {
        walk(entry.get("Plan").unwrap_or(entry), deletes, updates, &mut out);
    }
    out
}

/// Whether a Postgres plan reads a table whole at any node ([`whole`]). Planned with sequential
/// scans off, a plan whose one condition is a lookup by a key's columns reads a table whole only
/// where no index serves the lookup, so for a foreign key's check this is decisive, where a
/// statement's own plan is held to the catalog ([`postgres`]).
#[cfg(any(feature = "postgres", test))]
pub(crate) fn postgres_reads_whole(plan: &Value, catalog: &PgCatalog) -> bool {
    fn walk(node: &Value, catalog: &PgCatalog) -> bool {
        whole(node, catalog) || node["Plans"].as_array().is_some_and(|children| children.iter().any(|child| walk(child, catalog)))
    }
    walk(plan.get(0).and_then(|p| p.get("Plan")).unwrap_or(plan), catalog)
}

/// The scans of a Postgres plan, `explain (verbose, format json)`'s answer, planned with
/// sequential scans off and for any values of the parameters (a generic plan), so that a sequential
/// scan, or an index read from end to end, is one the planner found no index to narrow. Each is
/// held to the catalog (the module's comment). A table read whole to filter it is a finding; one
/// read whole to join it, where the other side of the join is narrowed by a condition of its own;
/// one read whole with nothing to narrow it by (`select … from calls`) is the statement's own ask.
/// `placeholders` maps each `$n` of the plan to the placeholder the statement wrote.
pub fn postgres(plan: &Value, placeholders: &HashMap<String, String>, catalog: &PgCatalog) -> Vec<Scan> {
    let mut out = Vec::new();
    let root = plan.get(0).and_then(|p| p.get("Plan")).unwrap_or(plan);
    postgres_node(root, placeholders, catalog, &mut out);
    distinct(out)
}

fn postgres_node(node: &Value, placeholders: &HashMap<String, String>, catalog: &PgCatalog, out: &mut Vec<Scan>) {
    let children = node["Plans"].as_array().map(Vec::as_slice).unwrap_or_default();
    // A table read whole to filter it, or through an index whose first column its condition
    // leaves out, which reads the whole index.
    if whole(node, catalog) {
        for condition in ["Filter", "Index Cond", "Recheck Cond"].iter().filter_map(|k| node[*k].as_str()) {
            if let Some(scan) = postgres_scan(node, condition, None, placeholders, catalog) {
                out.push(scan);
            }
        }
    }
    let kind = node["Node Type"].as_str().unwrap_or_default();
    if (kind.ends_with("Join") || kind == "Nested Loop") && children.len() == 2 {
        if let Some(condition) = ["Hash Cond", "Merge Cond", "Join Filter"].iter().find_map(|k| node[*k].as_str()) {
            // A side whose every row the join keeps (an outer join's preserved side) is read whole
            // by the statement's own ask.
            let sides: &[(usize, usize)] = match node["Join Type"].as_str().unwrap_or("Inner") {
                "Left" | "Anti" => &[(1, 0)],
                "Right" | "Right Anti" => &[(0, 1)],
                "Full" => &[],
                _ => &[(0, 1), (1, 0)],
            };
            for (side, other) in sides.iter().map(|&(s, o)| (&children[s], &children[o])) {
                if let Some(scan) = beneath(side, catalog) {
                    if narrowed(other) {
                        if let Some(found) = postgres_scan(scan, condition, Some(true), placeholders, catalog) {
                            out.push(found);
                        }
                    }
                }
            }
        }
    }
    for child in children {
        postgres_node(child, placeholders, catalog, out);
    }
}

/// The finding of a scan node read whole by `condition`, if the catalog confirms it: the condition
/// compares a column of the node's table as an index could serve, and no index on the table
/// starts with one. `join` says it's a join's condition; else it's a join where the condition reads
/// another table too.
fn postgres_scan(node: &Value, condition: &str, join: Option<bool>, placeholders: &HashMap<String, String>, catalog: &PgCatalog) -> Option<Scan> {
    let relation = node["Relation Name"].as_str()?;
    let schema = node["Schema"].as_str().unwrap_or_default();
    // A system catalog takes no index of the user's.
    if schema == "pg_catalog" || schema == "information_schema" {
        return None;
    }
    let alias = node["Alias"].as_str().unwrap_or(relation);
    let tokens = pg_tokens(condition);
    let mine = |c: &Compared| c.alias.as_deref().is_none_or(|a| a == alias);
    if !compared(&tokens).iter().any(mine) {
        return None;
    }
    let key = (schema.to_string(), relation.to_string());
    let leading = catalog.leading.get(&key).map(Vec::as_slice).unwrap_or_default();
    let indexed = |c: &Compared| mine(c) && c.bare && leading.contains(&c.column) && (!c.cast || catalog.textual.contains(&(key.0.clone(), key.1.clone(), c.column.clone())));
    let reads = |t: &[Tok]| column_refs(t).iter().any(|(a, _)| a.as_deref().is_none_or(|a| a == alias));
    if served(&tokens, &reads, &|t: &[Tok]| compared(t).iter().any(&indexed)) {
        return None;
    }
    let join = join.unwrap_or_else(|| column_refs(&tokens).iter().any(|(a, _)| a.as_deref().is_some_and(|a| a != alias)));
    // A partition read through its partitioned table is reported as that table, under the name the
    // statement gave it, which Postgres numbers for each partition (`ev_1`); one the statement
    // names itself keeps its own.
    let (root, named) = match catalog.roots.get(&key).map(|(_, root)| root.clone()).filter(|root| root != relation && alias != relation) {
        Some(root) => (root, alias.rsplit_once('_').filter(|(_, n)| n.bytes().all(|b| b.is_ascii_digit())).map_or(alias, |(a, _)| a)),
        None => (relation.to_string(), alias),
    };
    let mut text = condition.to_string();
    // A filter reads its own table's columns, which need no name before them.
    if !join {
        for prefix in [format!("{alias}."), format!("\"{alias}\".")] {
            text = strip_prefix_words(&text, &prefix);
        }
    }
    Some(Scan { table: root.clone(), alias: Some(named.to_string()).filter(|a| *a != root), join, condition: Some(written(&text, placeholders)), columns: Vec::new() })
}

/// `text` without `prefix` where it starts a name, not where it ends one (`c.` in `calls.c.x`).
fn strip_prefix_words(text: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(prefix) {
        let before = rest[..at].chars().next_back();
        let starts = before.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.' || c == '"' || c == '$'));
        out.push_str(&rest[..at]);
        if !starts {
            out.push_str(prefix);
        }
        rest = &rest[at + prefix.len()..];
    }
    out.push_str(rest);
    out
}

/// Whether a scan node reads its table every row: a sequential scan; an index scan with no index
/// condition, or one that doesn't compare the index's first column, which reads the whole index;
/// or a bitmap scan built from such an index scan.
fn whole(node: &Value, catalog: &PgCatalog) -> bool {
    if node["Relation Name"].is_null() {
        return false;
    }
    match node["Node Type"].as_str().unwrap_or_default() {
        "Seq Scan" => true,
        "Index Scan" | "Index Only Scan" => !narrows_index(node, catalog),
        "Bitmap Heap Scan" => whole_bitmap(node, catalog),
        _ => false,
    }
}

/// Whether an index scan's condition compares the index's first column, so it reads part of it.
/// An index on an expression, whose first column the catalog doesn't name, is taken at its word.
fn narrows_index(node: &Value, catalog: &PgCatalog) -> bool {
    let Some(condition) = node["Index Cond"].as_str() else { return false };
    let schema = node["Schema"].as_str().unwrap_or_default().to_string();
    let index = node["Index Name"].as_str().unwrap_or_default().to_string();
    match catalog.index_leading.get(&(schema, index)) {
        Some(first) => column_refs(&pg_tokens(condition)).iter().any(|(_, c)| c == first),
        None => true,
    }
}

/// Whether a bitmap scan reads an index whole: its bitmap index scan doesn't narrow it, any branch
/// of an OR of them doesn't, or every branch of an AND doesn't.
fn whole_bitmap(node: &Value, catalog: &PgCatalog) -> bool {
    fn whole_index(p: &Value, heap: &Value, catalog: &PgCatalog) -> bool {
        let children = p["Plans"].as_array().map(Vec::as_slice).unwrap_or_default();
        match p["Node Type"].as_str().unwrap_or_default() {
            "Bitmap Index Scan" => !narrows_index(&Value::Object(with_schema(p, heap)), catalog),
            "BitmapAnd" => children.iter().all(|c| whole_index(c, heap, catalog)),
            _ => children.iter().any(|c| whole_index(c, heap, catalog)),
        }
    }
    node["Plans"].as_array().is_some_and(|plans| plans.iter().any(|p| whole_index(p, node, catalog)))
}

/// A bitmap index scan node, which names no schema, with its heap scan's.
fn with_schema(index: &Value, heap: &Value) -> serde_json::Map<String, Value> {
    let mut out = index.as_object().cloned().unwrap_or_default();
    out.entry("Schema").or_insert_with(|| heap["Schema"].clone());
    out
}

/// The scan that reads a join's side whole, through nodes that only pass its rows on (a hash, a
/// sort, a materialization), never through another join.
fn beneath<'p>(node: &'p Value, catalog: &PgCatalog) -> Option<&'p Value> {
    if whole(node, catalog) {
        return Some(node);
    }
    let kind = node["Node Type"].as_str()?;
    let children = node["Plans"].as_array()?;
    if node["Relation Name"].is_null() && children.len() == 1 && !kind.ends_with("Join") && kind != "Nested Loop" {
        beneath(&children[0], catalog)
    } else {
        None
    }
}

/// Whether a side of a join reads only some of its rows: a scan in it whose own condition (a filter
/// or an index condition) reads its own table alone, as a parameter or a constant narrows it, not
/// another table's row as a join's lookup does.
fn narrowed(node: &Value) -> bool {
    let alias = node["Alias"].as_str();
    let own = |condition: &str| {
        let refs = column_refs(&pg_tokens(condition));
        !refs.is_empty() && refs.iter().all(|(a, _)| a.is_none() || a.as_deref() == alias)
    };
    let here = alias.is_some() && ["Index Cond", "Recheck Cond", "Filter"].iter().any(|k| node[*k].as_str().is_some_and(own));
    here || node["Plans"].as_array().is_some_and(|plans| plans.iter().any(narrowed))
}

/// A token of a condition as Postgres writes it in a plan.
#[derive(Clone, Debug, PartialEq)]
enum Tok {
    /// A name, unquoted (as written) or quoted (its text).
    Name(String),
    Dot,
    Open,
    Close,
    /// `::`
    Cast,
    /// An operator, or another mark (`,`, `[`, `]`).
    Op(String),
    /// A parameter, a number or a string.
    Value,
}

fn pg_tokens(text: &str) -> Vec<Tok> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c == '"' {
            let mut name = String::new();
            i += 1;
            while i < chars.len() {
                if chars[i] == '"' {
                    if chars.get(i + 1) == Some(&'"') {
                        name.push('"');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                name.push(chars[i]);
                i += 1;
            }
            out.push(Tok::Name(name));
        } else if c == '\'' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(Tok::Value);
        } else if c == '$' || c.is_ascii_digit() {
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            out.push(Tok::Value);
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
            }
            out.push(Tok::Name(chars[start..i].iter().collect()));
        } else if c == '.' {
            out.push(Tok::Dot);
            i += 1;
        } else if c == '(' {
            out.push(Tok::Open);
            i += 1;
        } else if c == ')' {
            out.push(Tok::Close);
            i += 1;
        } else if c == ':' && chars.get(i + 1) == Some(&':') {
            out.push(Tok::Cast);
            i += 2;
        } else if c == ',' || c == '[' || c == ']' {
            out.push(Tok::Op(c.to_string()));
            i += 1;
        } else {
            let start = i;
            while i < chars.len() && "+-*/<>=~!@#%^&|`?".contains(chars[i]) {
                i += 1;
            }
            if i == start {
                i += 1;
            }
            out.push(Tok::Op(chars[start..i].iter().collect()));
        }
    }
    out
}

/// The words Postgres writes in a condition that are no column.
const KEYWORDS: [&str; 18] = ["AND", "OR", "NOT", "IS", "NULL", "TRUE", "FALSE", "ANY", "ALL", "ARRAY", "CASE", "WHEN", "THEN", "ELSE", "END", "IN", "DISTINCT", "FROM"];

/// The comparisons a btree index serves, and the null test `IS NULL`. Not `<>`, `IS DISTINCT FROM`,
/// `NOT IN` or a pattern, which a btree serves only for a prefix the plan can't show, nor another
/// kind of index's operators, which [`PgCatalog::leading`] doesn't hold.
const INDEXABLE: [&str; 6] = ["=", "<", ">", "<=", ">=", "IS"];

/// The types a column may be cast to in a plan and still read through its index: a `varchar` or
/// `char` column compared as `text`.
const SAME_INDEX: [&str; 6] = ["text", "character", "varchar", "bpchar", "name", "citext"];

/// Whether an index serves a condition, read as its AND's and OR's nest: an AND where an index
/// serves any of its terms, an OR where one serves every branch that reads the table (as a bitmap
/// scan of each would; a branch that reads none of it, as `$1 IS NULL` of an optional filter, is
/// the generic plan's, and a known value drops it), and a comparison where `leaf` says so.
fn served(tokens: &[Tok], reads: &dyn Fn(&[Tok]) -> bool, leaf: &dyn Fn(&[Tok]) -> bool) -> bool {
    let tokens = unwrapped(tokens);
    let ors = split_at(tokens, "OR");
    if ors.len() > 1 {
        let reading: Vec<&[Tok]> = ors.into_iter().filter(|b| reads(b)).collect();
        return !reading.is_empty() && reading.iter().all(|b| served(b, reads, leaf));
    }
    let ands = split_at(tokens, "AND");
    if ands.len() > 1 {
        return ands.iter().any(|t| served(t, reads, leaf));
    }
    leaf(tokens)
}

/// A condition without the parentheses around the whole of it.
fn unwrapped(mut tokens: &[Tok]) -> &[Tok] {
    while tokens.first() == Some(&Tok::Open) && tokens.last() == Some(&Tok::Close) && {
        let mut depth = 0;
        tokens.iter().enumerate().all(|(i, t)| {
            match t {
                Tok::Open => depth += 1,
                Tok::Close => depth -= 1,
                _ => {}
            }
            depth > 0 || i == tokens.len() - 1
        })
    } {
        tokens = &tokens[1..tokens.len() - 1];
    }
    tokens
}

/// A condition's parts at its top level, split at a word (`OR`, `AND`).
fn split_at<'t>(tokens: &'t [Tok], word: &str) -> Vec<&'t [Tok]> {
    let mut out = Vec::new();
    let (mut depth, mut from) = (0, 0);
    for (i, t) in tokens.iter().enumerate() {
        match t {
            Tok::Open => depth += 1,
            Tok::Close => depth -= 1,
            Tok::Name(w) if depth == 0 && w == word => {
                out.push(&tokens[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&tokens[from..]);
    out
}

/// A column a condition compares with an operator an index serves: bare, as an index on the column
/// serves it (`status = $1`, or a cast of it, `(status)::text = $1`), or inside an expression, as
/// only an index on the expression would (`lower(name) = $1`).
#[derive(Clone, Debug, PartialEq)]
struct Compared {
    alias: Option<String>,
    column: String,
    bare: bool,
    /// Whether the bare column is cast to a text type, which reads through its index only where
    /// the column is text already ([`PgCatalog::textual`]).
    cast: bool,
}

/// Each column reference of a condition: a name not followed by `(` (a function) or `.` (its
/// table), with the table's name where it has one.
fn column_refs(tokens: &[Tok]) -> Vec<(Option<String>, String)> {
    let mut out = Vec::new();
    for i in 0..tokens.len() {
        if let Some((alias, column, _)) = column_at(tokens, i) {
            out.push((alias, column));
        }
    }
    out
}

/// The column reference that starts at `i`, and the index just past it; none where `i` holds a
/// keyword, a function's name, a type after `::`, or the middle of a qualified name.
fn column_at(tokens: &[Tok], i: usize) -> Option<(Option<String>, String, usize)> {
    let Tok::Name(first) = &tokens[i] else { return None };
    if i > 0 && matches!(tokens[i - 1], Tok::Dot | Tok::Cast) {
        return None;
    }
    if matches!(tokens.get(i + 1), Some(Tok::Dot)) {
        let Some(Tok::Name(second)) = tokens.get(i + 2) else { return None };
        if matches!(tokens.get(i + 3), Some(Tok::Open | Tok::Dot)) {
            return None;
        }
        return Some((Some(first.clone()), second.clone(), i + 3));
    }
    if matches!(tokens.get(i + 1), Some(Tok::Open)) || KEYWORDS.contains(&first.as_str()) {
        return None;
    }
    Some((None, first.clone(), i + 1))
}

/// Each column the condition compares as an index could serve ([`Compared`]).
fn compared(tokens: &[Tok]) -> Vec<Compared> {
    // Whether each token is inside a group a NOT negates, as `NOT (ANY (…))` writes `NOT IN`.
    let mut negated = Vec::with_capacity(tokens.len());
    let mut groups: Vec<bool> = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        let inside = groups.last().copied().unwrap_or(false);
        match t {
            Tok::Open => groups.push(inside || (i > 0 && tokens[i - 1] == Tok::Name("NOT".into()))),
            Tok::Close => {
                groups.pop();
            }
            _ => {}
        }
        negated.push(inside);
    }
    let mut out = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        let op = match t {
            Tok::Op(op) => op.as_str(),
            // `IS NULL`, not `IS NOT NULL` or `IS DISTINCT FROM`.
            Tok::Name(word) if word == "IS" && tokens.get(i + 1) == Some(&Tok::Name("NULL".into())) => "IS",
            _ => continue,
        };
        if !INDEXABLE.contains(&op) || negated[i] {
            continue;
        }
        let (left, right) = (operand(tokens, i, false), operand(tokens, i, true));
        // Two columns of one row, compared with each other, which no index on either narrows.
        if let ([l], [r]) = (left.as_slice(), right.as_slice()) {
            if l.alias == r.alias {
                continue;
            }
        }
        out.extend(left);
        out.extend(right);
    }
    out
}

/// The columns of the operand on one side of the operator at `at`: bare where the operand is a
/// column alone, under casts and parentheses, and inside an expression otherwise.
fn operand(tokens: &[Tok], at: usize, right: bool) -> Vec<Compared> {
    // The operand's tokens: back to the operator, `(`, `,`, AND or OR at its own depth, or on to them.
    let mut depth = 0i32;
    let (start, end) = if right {
        let mut j = at + 1;
        while j < tokens.len() {
            match &tokens[j] {
                Tok::Open => depth += 1,
                Tok::Close if depth == 0 => break,
                Tok::Close => depth -= 1,
                Tok::Op(o) if depth == 0 && (o == "," || INDEXABLE.contains(&o.as_str()) || o == "<>") => break,
                Tok::Name(w) if depth == 0 && (w == "AND" || w == "OR") => break,
                _ => {}
            }
            j += 1;
        }
        (at + 1, j)
    } else {
        let mut j = at;
        while j > 0 {
            match &tokens[j - 1] {
                Tok::Close => depth += 1,
                Tok::Open if depth == 0 => break,
                Tok::Open => depth -= 1,
                Tok::Op(o) if depth == 0 && (o == "," || INDEXABLE.contains(&o.as_str()) || o == "<>") => break,
                Tok::Name(w) if depth == 0 && (w == "AND" || w == "OR" || w == "NOT") => break,
                _ => {}
            }
            j -= 1;
        }
        (j, at)
    };
    let side = &tokens[start..end];
    let refs: Vec<(Option<String>, String, usize, usize)> = (0..side.len()).filter_map(|i| column_at(side, i).map(|(a, c, past)| (a, c, i, past))).collect();
    // Bare: one column, and around it only parentheses and casts to a text type.
    let mut cast = false;
    let bare = refs.len() == 1 && {
        let (_, _, begin, past) = &refs[0];
        side[..*begin].iter().all(|t| *t == Tok::Open) && {
            let mut k = *past;
            let mut ok = true;
            while k < side.len() {
                match (&side[k], side.get(k + 1)) {
                    (Tok::Close, _) => k += 1,
                    (Tok::Cast, Some(Tok::Name(name))) if SAME_INDEX.contains(&name.as_str()) => {
                        cast = true;
                        k += 2;
                        // A type of more than one word, or an array of it.
                        while matches!(side.get(k), Some(Tok::Name(_)) | Some(Tok::Op(_))) && !matches!(side.get(k), Some(Tok::Op(o)) if o != "[" && o != "]") {
                            k += 1;
                        }
                    }
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            ok
        }
    };
    refs.into_iter().map(|(alias, column, _, _)| Compared { alias, column, bare, cast: bare && cast }).collect()
}

/// Each `$n` of a Postgres statement's rewritten text, and the placeholder the statement wrote
/// there (`:status`), its `::type` left off.
pub fn placeholders(sql: &str, rewritten: &reylo_engine_core::lex::Rewritten) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for &(os, oe, rs, re) in &rewritten.spans {
        let (Some(original), Some(text)) = (sql.get(os..oe), rewritten.sql.get(rs..re)) else { continue };
        let number: String = text.chars().take_while(|c| *c == '$' || c.is_ascii_digit()).collect();
        if number.len() > 1 {
            out.entry(number).or_insert_with(|| original.split("::").next().unwrap_or(original).trim_end().to_string());
        }
    }
    out
}

/// A condition as the plan writes it, its outer parentheses dropped and each `$n` outside a string
/// written as the statement wrote its placeholder.
pub(crate) fn written(condition: &str, placeholders: &HashMap<String, String>) -> String {
    let condition = condition.strip_prefix('(').and_then(|c| c.strip_suffix(')')).filter(|inner| balanced(inner)).unwrap_or(condition);
    let mut out = String::with_capacity(condition.len());
    let mut chars = condition.char_indices().peekable();
    let mut quoted = false;
    while let Some((i, c)) = chars.next() {
        if c == '\'' {
            quoted = !quoted;
        }
        if !quoted && c == '$' && chars.peek().is_some_and(|(_, d)| d.is_ascii_digit()) {
            let mut end = i + 1;
            while let Some((j, d)) = chars.peek().copied().filter(|(_, d)| d.is_ascii_digit()) {
                end = j + d.len_utf8();
                chars.next();
            }
            let number = &condition[i..end];
            out.push_str(placeholders.get(number).map_or(number, String::as_str));
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether a text's parentheses pair up, so that parentheses around it can be dropped.
fn balanced(text: &str) -> bool {
    let mut depth = 0i32;
    for c in text.chars() {
        depth += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        if depth < 0 {
            return false;
        }
    }
    depth == 0
}

/// One instruction of a SQLite program, as `explain` lists it. Its address, its cursors (`p1`
/// mostly) and its registers are the program's own: [`sqlite`] reads each program apart.
#[derive(Clone, Debug)]
pub struct Op {
    pub addr: i64,
    pub opcode: String,
    pub p1: i64,
    pub p2: i64,
    pub p3: i64,
}

/// What a cursor of a SQLite program reads: a table, or an index of one, and its columns in the
/// order its records hold them, which is the order `Column` counts.
#[derive(Clone, Debug)]
pub struct Btree {
    pub table: String,
    pub columns: Vec<String>,
    /// Whether it is an index of the table, rather than the table itself.
    pub index: bool,
}

/// What a SQLite program's cursors read, by database and root page, and the first column of each
/// index on each table.
#[derive(Clone, Debug, Default)]
pub struct SqliteCatalog {
    pub roots: HashMap<(i64, i64), Btree>,
    pub leading: HashMap<String, Vec<String>>,
}

/// COLLATE inside a CAST is part of the expression, distinct from the
/// collation of the comparison or index key.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct SqliteCast {
    pub ty: String,
    pub input_collation: Option<String>,
}

/// Distinct filter expressions by table, column and affinity.
pub(crate) type SqliteFilterCasts = HashMap<(String, String, i64), std::collections::HashSet<SqliteCast>>;

#[derive(Clone, Default)]
pub(crate) struct SqliteChecks {
    pub catalog: SqliteCatalog,
    /// Indexes whose leading column has a known collation. A rowid or a host's
    /// column-only index stays in `catalog.leading`.
    pub collated: HashMap<String, Vec<(String, String)>>,
    pub casts: SqliteFilterCasts,
    /// Leading casts by table (column, expression and collation), and stored casts
    /// anywhere in an index, by database, root page and column number.
    pub cast_indexes: HashMap<String, Vec<(String, SqliteCast, String)>>,
    pub stored_casts: HashMap<(i64, i64, usize), (String, SqliteCast)>,
    /// Comparison collations by program and instruction address. A trigger
    /// starts numbering its instructions at zero again.
    pub comparisons: HashMap<(usize, i64), String>,
    pub foreign_keys: HashMap<String, Vec<SqliteKey>>,
}

/// A SQLite foreign key: its columns, in the order it declares them, the table it refers to, and
/// whether SQLite can look the rows that refer to a row up by an index, as the key's check does
/// (none where that couldn't be asked). An index whose first column is the key's needn't serve the
/// check: SQLite compares by the referenced column's collation and affinity, which the index's must
/// match, so SQLite is asked.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SqliteKey {
    pub columns: Vec<String>,
    pub references: String,
    pub lookup: Option<bool>,
}

/// The tests that skip a row unless a comparison an index serves holds: `Ne` skips the rows not
/// equal, as `=` compiles, the order tests a range, and `NotNull` the rows `is null` doesn't keep.
/// Not `Eq`, which skips the equal rows, as `<>` compiles; nor `IsNull`, which a join's lookup
/// makes before it looks a row up; nor a
/// truth test of an expression (`like`, a function's result); nor a lookup in a temporary table,
/// as `distinct` makes.
const TESTS: [&str; 6] = ["Ne", "Lt", "Le", "Gt", "Ge", "NotNull"];

/// The comparisons that can jump to another arm of a condition or past it.
const BRANCHES: [&str; 8] = ["Eq", "Ne", "Lt", "Le", "Gt", "Ge", "IsNull", "NotNull"];

/// The scans of a SQLite statement, from `explain`'s listing of it: the statement's own program,
/// then a program for each trigger it fires and each foreign key action it takes (`on delete
/// cascade`), which a `Program` instruction runs. Each program counts its addresses from 0 and
/// numbers its cursors and registers apart from the others, so each is read on its own
/// ([`sqlite_program`]). `explain query plan`, with the plans of triggers on, names the columns
/// of every program's automatic indexes (`automatic`) in the same order, so each program takes the
/// lists the ones before it left. One count the programs share is the statement's broken foreign
/// keys, which only an `FkCounter 0` adding to it raises: where none does, a loop that runs only
/// while it is above zero never runs.
pub fn sqlite(listing: &[Op], automatic: &[Vec<String>], catalog: &SqliteCatalog) -> Vec<Scan> {
    match sqlite_reading(listing, Scope::Statement, || Ok::<_, std::convert::Infallible>(automatic.to_vec()), || Ok(SqliteChecks { catalog: catalog.clone(), ..Default::default() })) {
        Ok(scans) => scans.into_iter().map(|finding| finding.scan).collect(),
        Err(never) => match never {},
    }
}

/// [`sqlite`], reading the automatic indexes' lists and the catalog only once a loop could be
/// reported, and answering with the first that fails to be read: most programs (a lookup by key, a
/// read of every row with no filter) have no such loop, and need neither.
pub(crate) fn sqlite_reading<E>(listing: &[Op], scope: Scope, automatic: impl FnOnce() -> Result<Vec<Vec<String>>, E>, catalog: impl FnOnce() -> Result<SqliteChecks, E>) -> Result<Vec<Finding>, E> {
    let (automatic, catalog) = (Lazy::new(automatic), Lazy::new(catalog));
    let breaks_keys = listing.iter().any(|o| o.opcode == "FkCounter" && o.p1 == 0 && o.p2 > 0);
    // A host distinguishes column orders. The CLI reports one finding per set, in the
    // order first seen: predicates in two arms of a union, or a key's check and its
    // cascade, can test the same columns in different orders.
    let mut out: Vec<Finding> = Vec::new();
    // How many automatic indexes the programs before this one build, whose lists come first.
    let mut built = 0;
    for (program, ops) in listing.chunk_by(|a, b| b.addr > a.addr).enumerate() {
        for finding in sqlite_program(ops, program, built, &automatic, breaks_keys, &catalog)? {
            let scan = &finding.scan;
            if !out.iter().any(|s| {
                let cols = &s.scan.columns;
                if s.scan.table != scan.table || cols.len() != scan.columns.len() {
                    return false;
                }
                if scope == Scope::WithKeys {
                    cols.iter().all(|c| scan.columns.contains(c))
                } else {
                    cols == &scan.columns
                }
            }) {
                out.push(finding);
            }
        }
        built += ops.iter().filter(|o| o.opcode == "OpenAutoindex").count();
    }
    Ok(out)
}

/// What [`sqlite_reading`] reads the first time a loop needs it, and keeps for the statement's
/// other loops. A read that fails is the answer it gives, which then asks nothing more of it.
struct Lazy<T, F> {
    value: std::cell::OnceCell<T>,
    read: std::cell::Cell<Option<F>>,
}

impl<T, E, F: FnOnce() -> Result<T, E>> Lazy<T, F> {
    fn new(read: F) -> Self {
        Lazy { value: std::cell::OnceCell::new(), read: std::cell::Cell::new(Some(read)) }
    }

    /// The value, read now where it isn't yet.
    fn get(&self) -> Result<&T, E> {
        if let Some(read) = self.read.take() {
            let _ = self.value.set(read()?);
        }
        Ok(self.value.get().expect("asked again after its read failed"))
    }
}

/// The scans of one SQLite program. SQLite's `explain query plan` writes `SCAN calls` for a table
/// it reads whole whether it filters the rows or not, so the program is read instead: a loop that
/// starts at a table's (or an index's) first row and goes to its next, and that skips a row on a
/// test ([`TESTS`]), reads the table whole to filter it. Each test is traced back through its
/// registers to the column it compares, read bare or through a cast or function. A bare key
/// can use its index under the same collation. A test that compares another table's column is
/// a join; a trigger's `old` and `new` values, which the program reads from the one that runs
/// it (`Param`), are no table's. Where SQLite builds an automatic index for a join, no
/// saved index serves it. The columns come from `explain query plan` (`automatic`, one list per
/// automatic index, in the program's order). A loop behind an `FkIfZero 0`, which looks for the
/// rows a parent's new key repairs, is read only where the statement can break a key
/// (`breaks_keys`). The program's automatic indexes take the statement's lists from the
/// `built`-th on.
fn sqlite_program<E>(ops: &[Op], program: usize, built: usize, automatic: &Lazy<Vec<Vec<String>>, impl FnOnce() -> Result<Vec<Vec<String>>, E>>, breaks_keys: bool, catalog: &Lazy<SqliteChecks, impl FnOnce() -> Result<SqliteChecks, E>>) -> Result<Vec<Finding>, E> {
    // What each cursor reads, once a loop is to be held to the catalog.
    let mut opened: Option<HashMap<i64, &Btree>> = None;
    // Each automatic index the program builds takes the next list, whatever fills it: a table's
    // loop, or a subquery's rows.
    let autoindexes: Vec<(i64, i64, usize)> = ops.iter().filter(|o| o.opcode == "OpenAutoindex").enumerate().map(|(k, o)| (o.addr, o.p1, built + k)).collect();
    let loop_of = |start: &Op| ops.iter().find(|o| o.addr > start.addr && (o.opcode == "Next" || o.opcode == "Prev") && o.p1 == start.p1).map(|n| (start.addr, n.addr));
    let loops: Vec<(i64, i64, i64)> = ops.iter().filter(|o| o.opcode == "Rewind" || o.opcode == "Last").filter_map(|s| loop_of(s).map(|(a, b)| (s.p1, a, b))).collect();
    // Cast changes a register in place. Keep its affinity and the original
    // source, but don't mistake a nested cast for a direct one.
    #[derive(Clone, Copy)]
    enum Operand<'a> { Bare, Cast(i64), Stored(&'a SqliteCast), Expression }
    let source = |reg: i64, at: i64| {
        let mut operand = Operand::Bare;
        for op in ops.iter().rev().filter(|o| o.addr < at && writes(o) == Some(reg)) {
            if op.opcode != "Cast" {
                return Some((op, operand));
            }
            operand = if matches!(operand, Operand::Bare) { Operand::Cast(op.p2) } else { Operand::Expression };
        }
        None
    };
    let mut out = Vec::new();
    for &(cursor, from, to) in &loops {
        if !breaks_keys && ops.iter().any(|o| o.opcode == "FkIfZero" && o.p1 == 0 && o.addr < from && o.p2 > to) {
            continue;
        }
        let nested: Vec<(i64, i64)> = loops.iter().filter(|&&(_, a, b)| a > from && b < to).map(|&(_, a, b)| (a, b)).collect();
        let own = |o: &&Op| o.addr > from && o.addr < to && !nested.iter().any(|&(a, b)| o.addr > a && o.addr < b);
        // The loop that fills an automatic index, in its own body rather than a loop inside it,
        // with the columns of the index it fills: the last opened on that cursor before it.
        let fills = ops.iter().filter(own).find_map(|i| (i.opcode == "IdxInsert").then(|| autoindexes.iter().filter(|(at, c, _)| *c == i.p1 && *at < i.addr).last()).flatten());
        // The tests that skip a row.
        let skips: Vec<&Op> = ops.iter().filter(own).filter(|o| TESTS.contains(&o.opcode.as_str()) && o.p2 == to).collect();
        // A loop that does neither reads its table whole for no condition an index could serve.
        if fills.is_none() && skips.is_empty() {
            continue;
        }
        let checks = catalog.get()?;
        let catalog = &checks.catalog;
        let opened = &*opened.get_or_insert_with(|| ops.iter().filter(|o| o.opcode == "OpenRead" || o.opcode == "OpenWrite").filter_map(|op| catalog.roots.get(&(op.p3, op.p2)).map(|b| (op.p1, b))).collect());
        if let Some(&(_, _, list)) = fills {
            if let Some(read) = opened.get(&cursor).filter(|r| !r.table.starts_with("sqlite_")) {
                let columns = automatic.get()?.get(list).cloned().unwrap_or_default();
                out.push(Scan { table: read.table.clone(), alias: None, join: true, condition: None, columns }.into());
            }
            continue;
        }
        let Some(read) = opened.get(&cursor).filter(|r| !r.table.starts_with("sqlite_")) else { continue };
        // The cursors on this loop's row: its own, and the table's behind an index the loop reads
        // (`DeferredSeek`); another cursor on the same table, as a self-join opens, is another row.
        // A table read through an index is looked up by the row's own key: by its rowid from the
        // index (`IdxRowid`), or, `WITHOUT ROWID`, by the key the index holds (`NotFound`). A seek
        // by another value, as a self-join's lookup of the other row, is another row.
        let same_table = |c: i64| opened.get(&c).is_some_and(|b| b.table == read.table);
        let own_key = |seek: &Op| match seek.opcode.as_str() {
            "NotFound" | "Found" => read.index,
            _ => source(seek.p3, seek.addr).is_some_and(|(w, operand)| matches!(operand, Operand::Bare) && w.opcode == "IdxRowid" && w.p1 == cursor),
        };
        let rows: Vec<i64> = std::iter::once(cursor)
            .chain(ops.iter().filter(own).filter(|o| o.opcode == "DeferredSeek" && o.p1 == cursor).map(|o| o.p3))
            .chain(ops.iter().filter(own).filter(|o| matches!(o.opcode.as_str(), "NotFound" | "NotExists" | "SeekRowid" | "Found") && o.p1 != cursor && same_table(o.p1) && own_key(o)).map(|o| o.p1))
            .collect();
        // An OR's earlier tests can skip the rest of an arm or jump past the next one.
        let last = skips.iter().map(|o| o.addr).max().expect("a loop that skips a row");
        let branches: Vec<&Op> = ops.iter().filter(own).filter(|o| BRANCHES.contains(&o.opcode.as_str()) && o.addr < last && o.p2 > o.addr && o.p2 < to).collect();
        let leading = catalog.leading.get(&read.table).map(Vec::as_slice).unwrap_or_default();
        // IS NULL needs no collation. Where SQLite names none, keep the column-only
        // check: the plan may have passed up a usable index on cost alone.
        let matches_key = |name: &str, coll: &str, column: &str, test: &Op| {
            let comparison = checks.comparisons.get(&(program, test.addr));
            name.eq_ignore_ascii_case(column) && comparison.is_none_or(|p| p.eq_ignore_ascii_case(coll))
        };
        let cast_key = |column: &str, operand: Operand<'_>, test: &Op| {
            if program != 0 {
                return false;
            }
            let keys = checks.cast_indexes.get(&read.table).map(Vec::as_slice).unwrap_or_default();
            let serves = |cast: &SqliteCast| keys.iter().any(|(name, key, coll)| cast == key && matches_key(name, coll, column, test));
            match operand {
                // The same table can appear in more than one arm. Where the
                // instruction can't tell the casts apart, all must be covered.
                Operand::Cast(p2) => checks.casts.get(&(read.table.to_ascii_lowercase(), column.to_ascii_lowercase(), p2)).is_some_and(|casts| casts.iter().all(serves)),
                // A stored expression identifies the cast exactly.
                Operand::Stored(cast) => serves(cast),
                _ => false,
            }
        };
        // The column a test can narrow, and whether it reads another table's.
        // A rowid needs no index or column name in the finding.
        enum Tested<'a> {
            Column(&'a String, Operand<'a>),
            Rowid,
        }
        let read_test = |test: &Op| {
            let mut mine = None;
            let mut other = false;
            let regs: &[i64] = if test.opcode == "NotNull" || test.opcode == "IsNull" { &[test.p1] } else { &[test.p1, test.p3] };
            for &reg in regs {
                let Some((w, operand)) = source(reg, test.addr) else { continue };
                let (column, mut operand) = match w.opcode.as_str() {
                    "Rowid" | "IdxRowid" if rows.contains(&w.p1) && regs.len() == 2 => {
                        if !matches!(operand, Operand::Bare) && !leading.iter().any(|c| cast_key(c, operand, test)) {
                            return (None, false);
                        }
                        // SQLite loads constants and parameters in the initialization
                        // code after the loop. Don't count a value computed from this row.
                        let input = if reg == test.p1 { test.p3 } else { test.p1 };
                        let value = source(input, test.addr).or_else(|| {
                            let init = ops.first().filter(|op| op.opcode == "Init")?;
                            source(input, i64::MAX).filter(|(op, _)| op.addr >= init.p2)
                        });
                        return match value {
                            Some((v, _)) if VALUES.contains(&v.opcode.as_str()) => (Some(Tested::Rowid), false),
                            Some((v, _)) if matches!(v.opcode.as_str(), "Column" | "Rowid" | "IdxRowid") && !rows.contains(&v.p1) && opened.contains_key(&v.p1) => {
                                (Some(Tested::Rowid), true)
                            }
                            _ => (None, false),
                        };
                    }
                    "Column" => (Some(w), operand),
                    "Function" | "PureFunc" => (source(w.p2, w.addr).map(|(c, _)| c).filter(|c| c.opcode == "Column"), Operand::Expression),
                    _ => continue,
                };
                let Some(c) = column else { continue };
                let Some(b) = opened.get(&c.p1) else { continue };
                let Ok(k) = usize::try_from(c.p2) else { continue };
                let Some(mut name) = b.columns.get(k) else { continue };
                if program == 0 && name.is_empty() && b.index {
                    let root = ops.iter().rev().find(|o| o.addr < c.addr && o.p1 == c.p1 && matches!(o.opcode.as_str(), "OpenRead" | "OpenWrite"));
                    if let Some((column, cast)) = root.and_then(|o| checks.stored_casts.get(&(o.p3, o.p2, k))) {
                        name = column;
                        operand = if matches!(operand, Operand::Bare) { Operand::Stored(cast) } else { Operand::Expression };
                    }
                }
                if rows.contains(&c.p1) {
                    // No index narrows a comparison of two columns of this row.
                    if mine.is_some() {
                        return (None, false);
                    }
                    mine = Some(Tested::Column(name, operand));
                } else {
                    other = true;
                }
            }
            (mine, other)
        };
        let (mut columns, mut join) = (Vec::new(), false);
        for (column, other) in skips.iter().chain(&branches).map(|t| read_test(t)) {
            if let Some(Tested::Column(name, _)) = column {
                columns.push(name.clone());
            }
            join |= other;
        }
        let columns = unique(columns);
        if columns.is_empty() {
            continue;
        }
        let served = |test: &Op| match read_test(test).0? {
            Tested::Rowid => Some(true),
            Tested::Column(c, Operand::Bare) => {
                let keys = checks.collated.get(&read.table).map(Vec::as_slice).unwrap_or_default();
                Some(leading.contains(c) || keys.iter().any(|(name, coll)| matches_key(name, coll, c, test)))
            }
            Tested::Column(c, operand) => Some(cast_key(c, operand, test)),
        };
        // A loop that counts the rows it keeps against the statement's foreign keys is a key's
        // check: SQLite looks up the rows that refer to a row the statement deletes, or whose key
        // it changes, by the key's columns, which name the key among the table's, and the program
        // opens the table it refers to. A key it can't name so, as one of two on the same columns
        // whose tables both stand in the program, is read as a filter.
        // SQLite's names are the same in any case of ASCII letters.
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let key = ops.iter().filter(own).any(|o| o.opcode == "FkCounter").then(|| {
            let mut keys = checks.foreign_keys.get(&read.table)?.iter().filter_map(|key| {
                let parent = opened.values().map(|b| &b.table).find(|t| same(t, &key.references))?;
                (key.columns.len() == columns.len() && key.columns.iter().all(|c| columns.iter().any(|d| same(c, d)))).then_some((key, parent))
            });
            keys.next().filter(|_| keys.next().is_none())
        }).flatten();
        // Whether an index serves the key's check is SQLite's word where it was asked.
        let is_served = match key.and_then(|(key, _)| key.lookup) {
            Some(lookup) => lookup,
            None if branches.is_empty() => skips.iter().copied().any(|t| served(t) == Some(true)),
            None => {
                let tests: Vec<_> = ops.iter().filter(own).filter(|o| o.addr <= last && o.p2 > o.addr && o.p2 <= to && BRANCHES.contains(&o.opcode.as_str())).collect();
                !sqlite_missing_index(&tests, to, served)
            }
        };
        if is_served {
            continue;
        }
        match key {
            // The key's columns, in the order it declares them, as the tables name them.
            Some((key, parent)) => {
                let columns = key.columns.iter().map(|c| columns.iter().find(|d| same(c, d)).unwrap_or(c).clone()).collect();
                let scan = Scan { table: read.table.clone(), alias: None, join: false, condition: None, columns };
                out.push(Finding { scan, foreign_key: Some(parent.clone()) });
            }
            None => out.push(Scan { table: read.table.clone(), alias: None, join, condition: None, columns }.into()),
        }
    }
    Ok(out)
}

/// Follow SQLite's short-circuit tests back from the loop body. An index on any
/// term serves an AND (take the better coverage), but every arm of an OR needs
/// one (take the worse). A path no index could narrow, like `<>` alone, isn't
/// a missing index. Keep one answer per instruction, not one per path.
fn sqlite_missing_index(tests: &[&Op], next: i64, served: impl Fn(&Op) -> Option<bool>) -> bool {
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Coverage { Unindexable, Missing, Indexed }
    use Coverage::*;

    let mut paths = vec![Unindexable; tests.len() + 1];
    let mut jumps_on_match = vec![false; tests.len()];
    for (i, test) in tests.iter().enumerate().rev() {
        let fallthrough = paths[i + 1];
        // A jump to Next rejects the row, so that path needs no index.
        // Otherwise it skips the right operand and reaches its fallthrough,
        // the opposite of its last jump. This distinguishes (A AND B) OR C
        // from A OR B OR C.
        let (yes, no) = if test.p2 == next {
            (fallthrough, Indexed)
        } else {
            let target = tests.partition_point(|op| op.addr < test.p2);
            if target == i + 1 {
                paths[i] = fallthrough;
                continue;
            }
            jumps_on_match[i] = !jumps_on_match[target - 1];
            if jumps_on_match[i] { (paths[target], fallthrough) } else { (fallthrough, paths[target]) }
        };
        let indexable = if jumps_on_match[i] {
            !matches!(test.opcode.as_str(), "Ne" | "NotNull")
        } else {
            TESTS.contains(&test.opcode.as_str())
        };
        let term = match indexable.then(|| served(test)).flatten() {
            None => Unindexable,
            Some(false) => Missing,
            Some(true) => Indexed,
        };
        // The comparison can narrow the matching path, not the alternative.
        paths[i] = term.max(yes).min(no);
    }
    paths[0] == Missing
}

/// Literals, bound values and trigger parameters, independent of the row.
const VALUES: [&str; 8] = ["Integer", "Int64", "Real", "String", "String8", "Blob", "Variable", "Param"];

/// The register an instruction writes. Even an expression we don't trace
/// can overwrite the register that held a key in an earlier comparison.
fn writes(op: &Op) -> Option<i64> {
    match op.opcode.as_str() {
        "Cast" | "AddImm" => Some(op.p1),
        "Column" | "Function" | "PureFunc" => Some(op.p3),
        "Add" | "Subtract" | "Multiply" | "Divide" | "Remainder" | "Concat" | "BitAnd" | "BitOr" | "ShiftLeft" | "ShiftRight" | "And" | "Or" => Some(op.p3),
        "Copy" | "SCopy" | "IntCopy" | "Null" | "IdxRowid" | "Rowid" | "Not" | "BitNot" | "ZeroOrNull" => Some(op.p2),
        code if VALUES.contains(&code) => Some(op.p2),
        _ => None,
    }
}

fn unique(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// The columns of each automatic index `explain query plan` lists, `(name=? AND kind=?)`, in order.
pub fn sqlite_automatic(details: &[String]) -> Vec<Vec<String>> {
    details
        .iter()
        .filter_map(|d| {
            let at = d.find(" USING AUTOMATIC ")?;
            let open = d[at..].find('(')? + at;
            let close = d[open..].find(')')? + open;
            Some(d[open + 1..close].split(" AND ").map(|t| t.split(['=', '<', '>']).next().unwrap_or(t).trim().to_string()).collect())
        })
        .collect()
}

/// Why a MySQL plan in another version of explain's JSON than the first says nothing.
const MYSQL_UNREAD: &str = "in another version of explain's JSON than the first, which isn't read";

/// The scans of a MySQL plan, `explain format=json`'s answer, read in the order the catalog answers
/// what each needs ([`MysqlPlan`]). MySQL plans with the parameters' values, and reads every row of
/// a table by `"access_type": "ALL"`, or `"index"` for an index read end to end, with its condition
/// in `attached_condition`. On a table with few rows it may read all of it even where an index
/// serves the condition, so a table is reported only where no index on it starts with a column the
/// condition compares (held to the catalog, as the module's comment says). A plan MySQL cut short
/// at a key lookup that found no row says nothing of the tables after it, which `unchecked` says.
/// This is the first version of the JSON, which opens with `query_block` and which the session is
/// set to for the plan; a plan in another (from the hypergraph optimizer, which answers in the
/// second whatever the session's setting) says it wasn't checked. Where `fold`, the server compares
/// table names without case ([`mysql_name`]).
pub fn mysql(plan: &Value, fold: bool) -> MysqlPlan {
    let mut read = MysqlPlan { fold, ..MysqlPlan::default() };
    if plan.get("query_block").is_some() {
        mysql_node(plan, &mut read, &[]);
    } else {
        read.unchecked = Some(MYSQL_UNREAD.to_string());
    }
    read
}

/// A table's, a database's or an alias's name as the server compares it: where `fold`, a server
/// whose `lower_case_table_names` is 1 or 2, which compares them without case, in lower case. Such a
/// server writes each in lower case in a plan's conditions and its rewritten statement, while the
/// plan's `table_name` keeps the statement's own spelling and the catalog the one the table was made
/// with, so every name the reader compares goes through this one rule. The catalog is asked by the
/// names as the server wrote them ([`MysqlPlan::tables`]), which it compares by its own case table.
pub fn mysql_name(name: &str, fold: bool) -> String {
    if fold { name.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect() } else { name.to_string() }
}

/// A MySQL plan's tables read whole by a condition that compares one of their columns as an index
/// serves, each a scan unless an index on its table starts with such a column. Only these need the
/// catalog: the name the plan gives each is a table the statement as MySQL rewrote it names
/// ([`mysql_aliases`]), and that table's indexes say whether one serves the condition. A plan with
/// none, as a key lookup's, needs neither.
#[derive(Default)]
pub struct MysqlPlan {
    whole: Vec<MysqlWhole>,
    unchecked: Option<String>,
    fold: bool,
    /// The name of each table the statement writes (an update's, a delete's, an insert's), as the
    /// server compares it.
    targets: Vec<String>,
}

/// The tables a MySQL statement names ([`mysql_aliases`]): by query block, the number MySQL gives
/// it (`/* select#N */`, a plan's `select_id`), each name in it and each table and database it
/// names there.
pub type MysqlAliases = HashMap<u64, HashMap<String, Vec<(String, String)>>>;

/// Why a whole read of a table MySQL names as it names another says nothing: a subquery merged
/// into the outer block as a semijoin can name its table as the outer one is named, in one block,
/// and MySQL's rewritten statement can leave a merged subquery's table out.
const MYSQL_SHARED: &str = "at a table named as another is, so that table wasn't checked";

/// A table [`MysqlPlan`] holds: the query blocks it is read in, its own and each enclosing one in
/// the plan, nearest first, the name the plan gives it, as the statement spells it and as the
/// server compares it ([`mysql_name`]), its condition and the columns that reads.
struct MysqlWhole {
    blocks: Vec<u64>,
    /// Whether it is the table the statement writes.
    writes: bool,
    written: String,
    name: String,
    /// Each database the condition names the table's own columns in.
    dbs: Vec<String>,
    condition: String,
    refs: Vec<MysqlColumn>,
}

/// A column a MySQL condition reads ([`mysql_columns`]): its database, where the condition names
/// one, and its table's name in the plan, each as the server compares it ([`mysql_name`]), and
/// whether it is compared bare, as an index serves ([`MYSQL_AFTER`]).
struct MysqlColumn {
    db: Option<String>,
    table: String,
    column: String,
    indexable: bool,
}

impl MysqlWhole {
    /// The table and its database, where `aliases` names it and it is not the server's own: one the
    /// rewritten statement doesn't name (a derived table) has no indexes to read. It is the table
    /// the nearest of its query blocks binds its name to, ending with the statement's own (block 0,
    /// where an update's, a delete's and an insert's own table is), in the database the plan's
    /// condition names it in: no other block's name can be its. An error where that block binds
    /// the name to several tables there, where the condition names it in two databases, or where
    /// none of its blocks binds the name in its database though another does, as where MySQL's
    /// rewritten statement leaves a merged subquery's table out. That statement's own part binds
    /// the name of each table it writes, `targets`, to that table, so another table of the plan
    /// named as one it writes is a table it leaves out too.
    fn table(&self, aliases: &MysqlAliases, fold: bool, targets: &[String]) -> Result<Option<(String, String)>, ()> {
        if self.dbs.len() > 1 {
            return Err(());
        }
        let fits = |(db, _): &&(String, String)| self.dbs.first().is_none_or(|own| mysql_name(db, fold) == *own);
        for block in self.blocks.iter().chain([&0]) {
            let mut tables = aliases.get(block).and_then(|names| names.get(&self.name)).into_iter().flatten().filter(fits);
            match (tables.next(), tables.next()) {
                (Some(_), None) if *block == 0 && !self.writes && targets.contains(&self.name) => return Err(()),
                (Some(table), None) => return Ok(Some(table.clone()).filter(|(db, _)| !["mysql", "information_schema", "performance_schema", "sys"].contains(&db.as_str()))),
                (Some(_), Some(_)) => return Err(()),
                (None, _) => {}
            }
        }
        if aliases.values().any(|names| names.contains_key(&self.name)) { Err(()) } else { Ok(None) }
    }
}

impl MysqlPlan {
    /// Whether the plan reads a table whole by a condition an index could serve.
    pub fn reads_whole(&self) -> bool {
        !self.whole.is_empty()
    }

    /// The tables read whole, each once, as `aliases` names them: those whose indexes
    /// [`MysqlPlan::planned`] needs.
    pub fn tables(&self, aliases: &MysqlAliases) -> Vec<(String, String)> {
        let mut tables: Vec<(String, String)> = self.whole.iter().filter_map(|whole| whole.table(aliases, self.fold, &self.targets).ok().flatten()).collect();
        tables.sort();
        tables.dedup();
        tables
    }

    /// The scans, each table read whole as `aliases` names it, held to its indexes: `leading` maps
    /// a table's indexes to their first column, the table and its database as the server compares
    /// them ([`mysql_name`]).
    pub fn planned(self, aliases: &MysqlAliases, leading: &HashMap<(String, String), HashMap<String, String>>) -> Planned {
        let (fold, mut unchecked, targets) = (self.fold, self.unchecked, self.targets);
        let scans = self.whole.into_iter().filter_map(|whole| {
            let key = match whole.table(aliases, fold, &targets) {
                Ok(key) => key?,
                Err(()) => {
                    unchecked.get_or_insert_with(|| MYSQL_SHARED.to_string());
                    return None;
                }
            };
            let firsts: Vec<&String> = leading.get(&(mysql_name(&key.0, fold), mysql_name(&key.1, fold))).map(|keys| keys.values().collect()).unwrap_or_default();
            // Served as the condition's AND's and OR's nest ([`mysql_served`]).
            if mysql_served(&whole.condition, &whole.name, &firsts, fold) {
                return None;
            }
            let columns = unique(whole.refs.iter().filter(|r| r.table == whole.name && r.indexable).map(|r| r.column.clone()).collect());
            let join = whole.refs.iter().any(|r| r.table != whole.name);
            // The table, or its alias, as the statement spells it.
            let (_, table) = key;
            let (table, alias) = if whole.name == mysql_name(&table, fold) { (whole.written, None) } else { (table, Some(whole.written)) };
            Some(Scan { table, alias, join, condition: None, columns })
        });
        let scans = distinct(scans.collect());
        Planned { scans, unchecked, reads: None }
    }
}

fn mysql_node(node: &Value, read: &mut MysqlPlan, blocks: &[u64]) {
    match node {
        Value::Array(items) => items.iter().for_each(|v| mysql_node(v, read, blocks)),
        Value::Object(fields) => {
            let nested: Vec<u64>;
            let blocks = match node["select_id"].as_u64() {
                Some(block) => {
                    nested = std::iter::once(block).chain(blocks.iter().copied()).collect();
                    &nested[..]
                }
                None => blocks,
            };
            if let Some(message) = node["message"].as_str() {
                if message.contains("const table") || message.starts_with("Impossible WHERE") {
                    read.unchecked = Some("at a key lookup that found no row, so the tables joined after it weren't checked".to_string());
                }
            }
            // A derived table or a WITH query that MySQL materializes is none of the catalog's tables,
            // whatever its name.
            let derived = node.get("materialized_from_subquery").is_some();
            let writes = ["update", "delete", "insert"].iter().any(|kind| node[*kind] == true);
            if let (true, Some(name)) = (writes, node["table_name"].as_str()) {
                read.targets.push(mysql_name(name, read.fold));
            }
            if let (Some(name), Some("ALL" | "index"), Some(condition), false) = (node["table_name"].as_str(), node["access_type"].as_str(), node["attached_condition"].as_str(), derived) {
                let (written, name) = (name.to_string(), mysql_name(name, read.fold));
                let refs = mysql_columns(condition, read.fold);
                if refs.iter().any(|r| r.table == name && r.indexable) {
                    let mut dbs: Vec<String> = refs.iter().filter(|r| r.table == name).filter_map(|r| r.db.clone()).collect();
                    dbs.sort();
                    dbs.dedup();
                    read.whole.push(MysqlWhole { blocks: blocks.to_vec(), writes, written, name, dbs, condition: condition.to_string(), refs });
                }
            }
            fields.values().for_each(|v| mysql_node(v, read, blocks));
        }
        _ => {}
    }
}

/// Whether an index serves a MySQL condition, read as its `and`'s and `or`'s nest, as [`served`]
/// reads Postgres's: an `and` where one serves any term, an `or` where one serves every branch that
/// compares a column of the table, a comparison where an index starts with its column.
fn mysql_served(condition: &str, table: &str, firsts: &[&String], fold: bool) -> bool {
    let ors = mysql_split(condition, " or ");
    if ors.len() > 1 {
        let reading: Vec<&str> = ors.into_iter().filter(|b| mysql_columns(b, fold).iter().any(|r| r.table == table && r.indexable)).collect();
        return !reading.is_empty() && reading.iter().all(|b| mysql_served(b, table, firsts, fold));
    }
    let ands = mysql_split(condition, " and ");
    if ands.len() > 1 {
        return ands.iter().any(|t| mysql_served(t, table, firsts, fold));
    }
    mysql_columns(condition, fold).iter().any(|r| r.table == table && r.indexable && firsts.contains(&&r.column))
}

/// A MySQL condition's parts at its top level, its parentheses dropped, split at a word (` or `).
fn mysql_split<'c>(condition: &'c str, word: &str) -> Vec<&'c str> {
    let mut text = condition.trim();
    while text.starts_with('(') && text.ends_with(')') && balanced(&text[1..text.len() - 1]) {
        text = &text[1..text.len() - 1];
    }
    let (mut out, mut depth, mut from, mut quoted) = (Vec::new(), 0i32, 0, None::<char>);
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match quoted {
            // A quote written twice, or after a backslash in a string, is the quote itself.
            Some(q) if c == q && chars.peek().map(|&(_, d)| d) == Some(q) => {
                chars.next();
            }
            Some('\'') if c == '\\' => {
                chars.next();
            }
            Some(q) if c == q => quoted = None,
            Some(_) => {}
            None if c == '\'' || c == '`' => quoted = Some(c),
            None if c == '(' => depth += 1,
            None if c == ')' => depth -= 1,
            None if depth == 0 && text[i..].starts_with(word) => {
                out.push(&text[from..i]);
                from = i + word.len();
                for _ in 1..word.chars().count() {
                    chars.next();
                }
            }
            None => {}
        }
    }
    out.push(&text[from..]);
    out
}

/// The comparisons beside a column that an index serves: equality, order, a range and a list, the
/// column on either side. Not `<>`, `like` or a function of the column.
const MYSQL_AFTER: [&str; 9] = [" = ", " < ", " > ", " <= ", " >= ", " <=> ", " between ", " in (", " is null"];
const MYSQL_BEFORE: [&str; 6] = [" = ", " < ", " > ", " <= ", " >= ", " <=> "];

/// The columns a MySQL condition reads ([`MysqlColumn`]): `` `db`.`t`.`c` ``, or `` `t`.`c` `` in a
/// condition MySQL writes without the database. A column MySQL tests only `is not null`, which it
/// adds itself to a join's columns, is none of the statement's conditions.
fn mysql_columns(condition: &str, fold: bool) -> Vec<MysqlColumn> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut out = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut began = 0;
    let mut chars = condition.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == '`' {
            if names.is_empty() {
                began = at;
            }
            let mut name = String::new();
            let mut end = condition.len();
            while let Some((i, c)) = chars.next() {
                if c == '`' {
                    if chars.peek().map(|&(_, d)| d) == Some('`') {
                        chars.next();
                        name.push('`');
                        continue;
                    }
                    end = i + 1;
                    break;
                }
                name.push(c);
            }
            names.push(name);
            if chars.peek().map(|&(_, d)| d) == Some('.') {
                chars.next();
                continue;
            }
            let after = condition[end..].trim_start_matches(')');
            if names.len() >= 2 && !after.starts_with(" is not null") {
                let before = &condition[..began];
                let indexable = MYSQL_AFTER.iter().any(|op| condition[end..].starts_with(op)) || MYSQL_BEFORE.iter().any(|op| before.ends_with(op));
                let db = names.len().checked_sub(3).map(|at| mysql_name(&names[at], fold));
                out.push(MysqlColumn { db, table: mysql_name(&names[names.len() - 2], fold), column: names[names.len() - 1].clone(), indexable });
                spans.push((began, end));
            }
            names.clear();
        } else if c == '\'' {
            // A string literal, whose text is no name.
            while let Some((_, c)) = chars.next() {
                if c == '\\' {
                    chars.next();
                } else if c == '\'' {
                    if chars.peek().map(|&(_, d)| d) == Some('\'') {
                        chars.next();
                        continue;
                    }
                    break;
                }
            }
            names.clear();
        } else {
            names.clear();
        }
    }
    // Two columns of one row, compared with each other, which no index on either narrows.
    for k in 1..out.len() {
        let between = condition[spans[k - 1].1..spans[k].0].trim();
        if (&out[k - 1].db, &out[k - 1].table) == (&out[k].db, &out[k].table) && MYSQL_BEFORE.iter().any(|op| op.trim() == between) {
            out[k - 1].indexable = false;
            out[k].indexable = false;
        }
    }
    out
}

/// The tables a MySQL statement names, each by the name the plan gives it, with its database, read
/// off the statement as MySQL rewrote it (the note `explain` leaves), where each table follows
/// `from`, `join`, `update`, `into` or a comma (or one of those and the parenthesis that opens a
/// join group) as `` `database`.`table` ``, and then its alias
/// where it has one: each name as the server compares it ([`mysql_name`]), and its table as the
/// statement as MySQL rewrote it spells it, by the query block that names it.
pub fn mysql_aliases(rewritten: &str, fold: bool) -> MysqlAliases {
    // The text as names between backquotes and what comes between them, each name with the query
    // block it is in: a block opens at `/* select#N */`, where a UNION's next block takes the place
    // of the one before at the same depth of parentheses, and closes with the parenthesis it opened
    // in. A string's text is none of these. What comes before the first is the statement's own,
    // block 0: an update's or a delete's table, and the table an insert writes.
    let mut pieces: Vec<(bool, String, u64)> = Vec::new();
    let (mut blocks, mut depth): (Vec<(u64, usize)>, usize) = (vec![(0, 0)], 0);
    let mut chars = rewritten.char_indices().peekable();
    let mut text = String::new();
    while let Some((at, c)) = chars.next() {
        match c {
            '`' => {
                pieces.push((false, std::mem::take(&mut text), 0));
                let mut name = String::new();
                while let Some((_, c)) = chars.next() {
                    if c == '`' {
                        if chars.peek().map(|&(_, d)| d) == Some('`') {
                            chars.next();
                            name.push('`');
                            continue;
                        }
                        break;
                    }
                    name.push(c);
                }
                pieces.push((true, name, blocks.last().map_or(0, |&(block, _)| block)));
                continue;
            }
            // A quote written twice, or after a backslash, is the quote itself.
            '\'' => {
                text.push(c);
                while let Some((_, c)) = chars.next() {
                    text.push(c);
                    if c == '\\' {
                        text.extend(chars.next().map(|(_, d)| d));
                    } else if c == '\'' {
                        match chars.peek() {
                            Some(&(_, '\'')) => text.extend(chars.next().map(|(_, d)| d)),
                            _ => break,
                        }
                    }
                }
                continue;
            }
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                while blocks.len() > 1 && blocks.last().is_some_and(|&(_, opened)| opened > depth) {
                    blocks.pop();
                }
            }
            '/' if rewritten[at..].starts_with("/* select#") => {
                if let Some(block) = rewritten[at + "/* select#".len()..].split(|c: char| !c.is_ascii_digit()).next().and_then(|n| n.parse().ok()) {
                    match blocks.last_mut() {
                        Some(top) if top.1 == depth => top.0 = block,
                        _ => blocks.push((block, depth)),
                    }
                }
            }
            _ => {}
        }
        text.push(c);
    }
    pieces.push((false, text, 0));
    // Each name an alias gives, and each a table's own name gives, by block; a block's alias wins
    // over a table's own name there.
    let (mut aliased, mut tabled): (MysqlAliases, MysqlAliases) = Default::default();
    for i in 1..pieces.len() {
        let at = |k: usize| pieces.get(i + k).map(|(name, text, _)| (*name, text.as_str()));
        let (Some((true, db)), Some((false, dot)), Some((true, table))) = (at(0), at(1), at(2)) else { continue };
        // A parenthesized join group opens with its first table, `join (`.
        let before = pieces[i - 1].1.trim_end().trim_end_matches('(').trim_end().to_ascii_lowercase();
        let after_table = ["from", "join", "update", "into", ","].iter().any(|w| before.ends_with(w));
        if dot != "." || !after_table || at(3).is_some_and(|(_, t)| t.starts_with('.')) {
            continue;
        }
        let alias = match (at(3), at(4), at(5)) {
            (Some((false, " ")), Some((true, alias)), next) if !next.is_some_and(|(_, t)| t.starts_with('.')) => alias,
            _ => table,
        };
        let named = (db.to_string(), table.to_string());
        for (names, name) in [(&mut aliased, alias), (&mut tabled, table)] {
            let tables = names.entry(pieces[i].2).or_default().entry(mysql_name(name, fold)).or_default();
            if !tables.contains(&named) {
                tables.push(named.clone());
            }
        }
    }
    for (block, names) in tabled {
        let block = aliased.entry(block).or_default();
        for (name, tables) in names {
            block.entry(name).or_insert(tables);
        }
    }
    aliased
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn placeholders(names: &[&str]) -> HashMap<String, String> {
        names.iter().enumerate().map(|(i, n)| (format!("${}", i + 1), format!(":{n}"))).collect()
    }

    /// The sample's catalog: `calls` with an index on `(workspace_id, at)`, `models` keyed by name,
    /// `workspaces` by id.
    fn catalog() -> PgCatalog {
        let key = |t: &str| ("public".to_string(), t.to_string());
        PgCatalog {
            roots: HashMap::new(),
            leading: [("calls", vec!["id", "workspace_id"]), ("models", vec!["name"]), ("workspaces", vec!["id"])].into_iter().map(|(t, c)| (key(t), c.into_iter().map(String::from).collect())).collect(),
            index_leading: [("calls_pkey", "id"), ("calls_workspace_id_at_idx", "workspace_id"), ("models_pkey", "name"), ("workspaces_pkey", "id")].into_iter().map(|(i, c)| (key(i), c.to_string())).collect(),
            textual: Default::default(),
            predicates: Default::default(),
        }
    }

    fn found(plan: &Value, names: &[&str]) -> Vec<String> {
        postgres(plan, &placeholders(names), &catalog()).iter().map(|s| s.message("Postgres")).collect()
    }

    #[test]
    fn a_postgres_filter_no_index_serves_is_reported_with_its_placeholders() {
        let plan = json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "calls", "Schema": "public", "Alias": "calls", "Disabled": true, "Filter": "(calls.status = $1)"}}]);
        assert_eq!(found(&plan, &["status"]), ["Postgres reads every row of calls: no index serves its filter status = :status"]);
        // An expression no index serves, although an index starts with its column.
        let plan = json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "models", "Schema": "public", "Alias": "models", "Filter": "(lower(models.name) = $1)"}}]);
        assert_eq!(found(&plan, &["name"]), ["Postgres reads every row of models: no index serves its filter lower(name) = :name"]);
    }

    #[test]
    fn a_postgres_join_to_a_narrowed_side_is_reported_and_an_index_read_whole_to_filter_too() {
        // `select m.provider, count(*) from models m join calls c on c.model = m.name where m.provider = $1 group by m.provider`, on Postgres 18.
        let plan = json!([{"Plan": {"Node Type": "Aggregate", "Plans": [{"Node Type": "Hash Join", "Hash Cond": "(c.model = m.name)", "Plans": [
            {"Node Type": "Seq Scan", "Relation Name": "calls", "Schema": "public", "Alias": "c", "Disabled": true},
            {"Node Type": "Hash", "Plans": [{"Node Type": "Index Scan", "Index Name": "models_pkey", "Relation Name": "models", "Schema": "public", "Alias": "m", "Filter": "(m.provider = $1)"}]}
        ]}]}}]);
        assert_eq!(found(&plan, &["provider"]), ["Postgres reads every row of calls: no index serves its join on c.model = m.name", "Postgres reads every row of models: no index serves its filter provider = :provider"]);
    }

    #[test]
    fn postgres_reports_nothing_an_index_serves_nothing_narrows_or_no_index_could_serve() {
        for (plan, why) in [
            (json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "workspaces", "Schema": "public", "Alias": "workspaces"}}]), "the statement asks for every row"),
            (json!([{"Plan": {"Node Type": "Bitmap Heap Scan", "Relation Name": "calls", "Schema": "public", "Alias": "calls", "Recheck Cond": "(calls.workspace_id = $1)", "Plans": [{"Node Type": "Bitmap Index Scan", "Index Name": "calls_workspace_id_at_idx", "Index Cond": "(calls.workspace_id = $1)"}]}}]), "an index serves the filter"),
            (json!([{"Plan": {"Node Type": "Nested Loop", "Plans": [{"Node Type": "Index Scan", "Index Name": "calls_pkey", "Relation Name": "calls", "Schema": "public", "Alias": "c", "Index Cond": "(c.id = $1)"}, {"Node Type": "Index Scan", "Index Name": "models_pkey", "Relation Name": "models", "Schema": "public", "Alias": "m", "Index Cond": "(m.name = c.model)"}]}}]), "a join through a key"),
            (json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "calls", "Schema": "public", "Alias": "calls", "Filter": "(($1 IS NULL) OR (calls.workspace_id = $1))"}}]), "an optional filter an index serves once the value is known"),
            (json!([{"Plan": {"Node Type": "Limit", "Plans": [{"Node Type": "Index Scan", "Index Name": "calls_pkey", "Relation Name": "calls", "Schema": "public", "Alias": "calls", "Filter": "(calls.workspace_id = $1)"}]}}]), "an index the planner passed over for the order"),
            (json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "calls", "Schema": "public", "Alias": "calls", "Filter": "(calls.status <> $1)"}}]), "a condition no index serves"),
            // Three tables joined through keys, with nothing to narrow any: the statement asks for every row.
            (json!([{"Plan": {"Node Type": "Hash Join", "Hash Cond": "(c.model = m.name)", "Plans": [
                {"Node Type": "Merge Join", "Merge Cond": "(c.workspace_id = w.id)", "Plans": [{"Node Type": "Index Scan", "Index Name": "calls_workspace_id_at_idx", "Relation Name": "calls", "Schema": "public", "Alias": "c"}, {"Node Type": "Index Scan", "Index Name": "workspaces_pkey", "Relation Name": "workspaces", "Schema": "public", "Alias": "w"}]},
                {"Node Type": "Hash", "Plans": [{"Node Type": "Index Scan", "Index Name": "models_pkey", "Relation Name": "models", "Schema": "public", "Alias": "m"}]}
            ]}}]), "a join of every row"),
        ] {
            assert_eq!(found(&plan, &["x", "y"]), Vec::<String>::new(), "{why}: {plan}");
        }
    }

    #[test]
    fn an_index_whose_first_column_the_condition_leaves_out_is_read_whole() {
        // `select id from calls where at > $1`, on the index of (workspace_id, at).
        let plan = json!([{"Plan": {"Node Type": "Bitmap Heap Scan", "Relation Name": "calls", "Schema": "public", "Alias": "calls", "Recheck Cond": "(calls.at > $1)", "Plans": [{"Node Type": "Bitmap Index Scan", "Index Name": "calls_workspace_id_at_idx", "Index Cond": "(calls.at > $1)"}]}}]);
        assert_eq!(found(&plan, &["before"]), ["Postgres reads every row of calls: no index serves its filter at > :before"]);
    }

    #[test]
    fn a_partition_is_reported_once_as_its_partitioned_table() {
        let mut catalog = catalog();
        for n in 1..=3 {
            catalog.roots.insert(("public".into(), format!("ev_p{n}")), ("public".into(), "ev".into()));
        }
        let scan = |n: u32| json!({"Node Type": "Seq Scan", "Relation Name": format!("ev_p{n}"), "Schema": "public", "Alias": format!("ev_{n}"), "Filter": format!("(ev_{n}.kind = $1)")});
        let plan = json!([{"Plan": {"Node Type": "Append", "Plans": [scan(1), scan(2), scan(3)]}}]);
        let scans = postgres(&plan, &placeholders(&["kind"]), &catalog);
        assert_eq!(scans.iter().map(|s| (s.message("Postgres"), s.named().to_string())).collect::<Vec<_>>(), [("Postgres reads every row of ev: no index serves its filter kind = :kind".to_string(), "ev".to_string())]);
        // A partition the statement names itself is reported as itself.
        let plan = json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "ev_p2", "Schema": "public", "Alias": "ev_p2", "Filter": "(ev_p2.kind = $1)"}}]);
        assert_eq!(postgres(&plan, &placeholders(&["kind"]), &catalog)[0].table, "ev_p2");
    }

    #[test]
    fn every_branch_of_an_or_that_reads_the_table_needs_an_index() {
        let seq = |filter: &str| json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "calls", "Schema": "public", "Alias": "calls", "Filter": filter}}]);
        assert_eq!(found(&seq("((calls.workspace_id = $1) OR (calls.status = $2))"), &["w", "s"]), ["Postgres reads every row of calls: no index serves its filter (workspace_id = :w) OR (status = :s)"]);
        assert_eq!(found(&seq("((calls.workspace_id = $1) OR (calls.id = $2))"), &["w", "i"]), Vec::<String>::new());
        // An OR nested in an AND, one of whose branches no index serves, and an AND one term of which an index serves.
        assert_eq!(found(&seq("(((calls.workspace_id = $1) OR (calls.status = $2)) AND (calls.at > $3))"), &["w", "s", "a"]).len(), 1);
        assert_eq!(found(&seq("(((calls.workspace_id = $1) OR (calls.status = $2)) AND (calls.id = $3))"), &["w", "s", "i"]), Vec::<String>::new());
    }

    #[test]
    fn a_condition_no_btree_index_serves_is_no_finding_and_a_cast_to_another_type_is_one() {
        let seq = |filter: &str| json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "calls", "Schema": "public", "Alias": "calls", "Filter": filter}}]);
        for filter in ["(calls.status IS DISTINCT FROM $1)", "(NOT (calls.status IS DISTINCT FROM $1))", "(NOT (ANY (calls.status = (hashed SubPlan 1).col1)))", "(calls.status ~~ $1)", "(calls.status IS NOT NULL)", "(calls.at > calls.created)"] {
            assert_eq!(found(&seq(filter), &["x"]), Vec::<String>::new(), "{filter}");
        }
        // A day of a timestamp, which an index of the timestamp doesn't serve.
        let mut catalog = catalog();
        catalog.leading.get_mut(&("public".to_string(), "calls".to_string())).unwrap().push("at".into());
        assert_eq!(postgres(&seq("((calls.at)::date = $1)"), &placeholders(&["day"]), &catalog).len(), 1);
        // A timestamp cast to text isn't the text its index orders; a varchar column cast to text is.
        assert_eq!(postgres(&seq("((calls.at)::text = $1)"), &placeholders(&["day"]), &catalog).len(), 1);
        catalog.textual.insert(("public".into(), "calls".into(), "at".into()));
        assert_eq!(postgres(&seq("((calls.at)::text = $1)"), &placeholders(&["day"]), &catalog), []);
    }

    #[test]
    fn an_outer_joins_preserved_side_is_no_finding_and_a_filter_hides_no_join() {
        let catalog = catalog();
        // `parents p left join children c on c.parent_id = p.id and c.label = $1`.
        let left = json!([{"Plan": {"Node Type": "Hash Join", "Join Type": "Left", "Hash Cond": "(c.model = m.name)", "Plans": [
            {"Node Type": "Seq Scan", "Relation Name": "calls", "Schema": "public", "Alias": "c"},
            {"Node Type": "Hash", "Plans": [{"Node Type": "Seq Scan", "Relation Name": "models", "Schema": "public", "Alias": "m", "Filter": "(m.provider = $1)"}]}
        ]}}]);
        assert_eq!(postgres(&left, &placeholders(&["p"]), &catalog).iter().map(|s| s.message("Postgres")).collect::<Vec<_>>(), ["Postgres reads every row of models: no index serves its filter provider = :p"]);
        // A scan whose own filter no index could serve is still read whole for its join.
        let inner = json!([{"Plan": {"Node Type": "Hash Join", "Join Type": "Inner", "Hash Cond": "(c.model = m.name)", "Plans": [
            {"Node Type": "Seq Scan", "Relation Name": "calls", "Schema": "public", "Alias": "c", "Filter": "(c.status <> $2)"},
            {"Node Type": "Hash", "Plans": [{"Node Type": "Index Scan", "Index Name": "models_pkey", "Relation Name": "models", "Schema": "public", "Alias": "m", "Index Cond": "(m.name <= $1)"}]}
        ]}}]);
        assert_eq!(postgres(&inner, &placeholders(&["a", "b"]), &catalog).iter().map(|s| s.message("Postgres")).collect::<Vec<_>>(), ["Postgres reads every row of calls: no index serves its join on c.model = m.name"]);
    }

    #[test]
    fn an_index_condition_on_the_first_column_narrows_whatever_its_operator() {
        let mut catalog = catalog();
        catalog.index_leading.insert(("public".into(), "calls_body_gin".into()), "body".into());
        let plan = json!([{"Plan": {"Node Type": "Bitmap Heap Scan", "Relation Name": "calls", "Schema": "public", "Alias": "calls", "Recheck Cond": "(calls.body ? $1)", "Filter": "(calls.deleted_at > $2)", "Plans": [{"Node Type": "Bitmap Index Scan", "Index Name": "calls_body_gin", "Index Cond": "(calls.body ? $1)"}]}}]);
        assert_eq!(postgres(&plan, &placeholders(&["k", "t"]), &catalog), []);
    }

    #[test]
    fn a_comparison_is_bare_through_casts_and_parentheses_and_not_inside_a_function() {
        let c = |text: &str| compared(&pg_tokens(text)).into_iter().map(|c| (c.alias.unwrap_or_default(), c.column, c.bare)).collect::<Vec<_>>();
        assert_eq!(c("((calls.status)::text = $1)"), [("calls".into(), "status".into(), true)]);
        assert_eq!(c("(lower(m.name) = $1)"), [("m".into(), "name".into(), false)]);
        assert_eq!(c("((c.a = $1) OR (\"Odd\".\"B\" = 'x'::text))"), [("c".into(), "a".into(), true), ("Odd".into(), "B".into(), true)]);
        assert_eq!(c("(c.id = ANY ($1))"), [("c".into(), "id".into(), true)]);
        assert_eq!(c("(c.status <> $1)"), []);
        assert_eq!(c("(c.model = m.name)"), [("c".into(), "model".into(), true), ("m".into(), "name".into(), true)]);
    }

    #[test]
    fn a_condition_keeps_parentheses_that_are_its_own_and_strings_as_written() {
        let p = placeholders(&["a", "b"]);
        assert_eq!(written("((workspace_id = $1) OR (status = $2))", &p), "(workspace_id = :a) OR (status = :b)");
        assert_eq!(written("(a = $1) OR (b = $2)", &p), "(a = :a) OR (b = :b)");
        assert_eq!(written("(x = '$1')", &p), "x = '$1'");
        assert_eq!(strip_prefix_words("(calls.a = c.calls.b)", "calls."), "(a = c.calls.b)");
    }

    fn op(addr: i64, opcode: &str, p1: i64, p2: i64, p3: i64) -> Op {
        Op { addr, opcode: opcode.into(), p1, p2, p3 }
    }

    fn sample(leading: &[(&str, &[&str])]) -> SqliteCatalog {
        let cols = |c: &[&str]| c.iter().map(|s| s.to_string()).collect();
        SqliteCatalog {
            roots: [((0, 2), Btree { table: "workspaces".into(), columns: cols(&["id", "name"]), index: false }), ((0, 4), Btree { table: "models".into(), columns: cols(&["name", "provider"]), index: false }), ((0, 5), Btree { table: "calls".into(), columns: cols(&["id", "workspace_id", "model", "status", "at"]), index: false })].into_iter().collect(),
            leading: leading.iter().map(|(t, c)| (t.to_string(), cols(c))).collect(),
        }
    }

    #[test]
    fn a_sqlite_loop_that_skips_rows_on_a_test_is_a_filter_unless_an_index_starts_with_its_column() {
        // `select id from calls where status = ?1`, on SQLite 3.54, and `delete from calls where status = ?1`.
        for open in ["OpenRead", "OpenWrite"] {
            let ops = [op(1, open, 0, 5, 0), op(2, "Rewind", 0, 8, 0), op(3, "Column", 0, 3, 1), op(4, "Ne", 2, 7, 1), op(5, "Rowid", 0, 3, 0), op(6, "ResultRow", 3, 1, 0), op(7, "Next", 0, 3, 0)];
            let scans = sqlite(&ops, &[], &sample(&[]));
            assert_eq!(scans.iter().map(|s| s.message("SQLite")).collect::<Vec<_>>(), ["SQLite reads every row of calls: no index serves its filter on status"], "{open}");
            assert_eq!(sqlite(&ops, &[], &sample(&[("calls", &["status"])])), [], "{open}");
        }
    }

    #[test]
    fn a_sqlite_listing_reads_its_catalog_and_automatic_indexes_only_for_a_loop_that_could_be_reported() {
        let unread = |ops: &[Op]| sqlite_reading(ops, Scope::Statement, || Err("the automatic indexes"), || Err("the catalog"));
        // A lookup by key (`where id = ?1`), and a read of every row with no condition.
        assert_eq!(unread(&[op(1, "OpenRead", 0, 5, 0), op(2, "Variable", 1, 1, 0), op(3, "SeekRowid", 0, 6, 1), op(4, "Column", 0, 3, 2), op(5, "ResultRow", 2, 1, 0)]), Ok(vec![]));
        assert_eq!(unread(&[op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 6, 0), op(3, "Column", 0, 3, 1), op(4, "ResultRow", 1, 1, 0), op(5, "Next", 0, 3, 0)]), Ok(vec![]));
        // A loop that skips rows on a test is held to the catalog; one that fills an automatic
        // index takes its columns from `explain query plan` too.
        assert_eq!(unread(&[op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 8, 0), op(3, "Column", 0, 3, 1), op(4, "Ne", 2, 7, 1), op(5, "Rowid", 0, 3, 0), op(6, "ResultRow", 3, 1, 0), op(7, "Next", 0, 3, 0)]), Err("the catalog"));
        let filled = [op(1, "OpenRead", 0, 4, 0), op(2, "OpenAutoindex", 1, 2, 0), op(3, "Rewind", 0, 7, 0), op(4, "Column", 0, 0, 1), op(5, "IdxInsert", 1, 1, 0), op(6, "Next", 0, 4, 0)];
        let checks = SqliteChecks { catalog: sample(&[]), ..Default::default() };
        assert_eq!(sqlite_reading(&filled, Scope::Statement, || Err("the automatic indexes"), || Ok(checks)), Err("the automatic indexes"));
    }

    #[test]
    fn a_sqlite_test_on_another_tables_column_is_a_join_and_a_plain_loop_or_a_null_test_is_nothing() {
        // `select w.name, c.id from workspaces w join calls c on c.model = w.name where w.id = ?1`.
        let ops = [op(1, "OpenRead", 0, 2, 0), op(2, "OpenRead", 1, 5, 0), op(4, "SeekRowid", 0, 13, 1), op(5, "Rewind", 1, 13, 0), op(6, "Column", 1, 2, 2), op(7, "Column", 0, 1, 3), op(8, "Ne", 3, 12, 2), op(9, "Column", 0, 1, 4), op(10, "Rowid", 1, 5, 0), op(11, "ResultRow", 4, 2, 0), op(12, "Next", 1, 6, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[]))[0].message("SQLite"), "SQLite reads every row of calls: no index serves its join on model");
        // `select id, name from workspaces`.
        let ops = [op(1, "OpenRead", 0, 2, 0), op(2, "Rewind", 0, 7, 0), op(3, "Rowid", 0, 1, 0), op(4, "Column", 0, 1, 2), op(5, "ResultRow", 1, 2, 0), op(6, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[])), []);
        // `select c.id, m.provider from calls c join models m on m.name = c.model`: a null test before the lookup.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "OpenRead", 1, 4, 0), op(4, "Rewind", 0, 13, 0), op(5, "Column", 0, 2, 1), op(6, "IsNull", 1, 12, 0), op(7, "SeekGE", 1, 12, 1), op(10, "ResultRow", 2, 2, 0), op(12, "Next", 0, 5, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[("models", &["name"])])), []);
        // `select id from calls where model <> ?1`: an Eq that skips the equal rows, which no index serves.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 8, 0), op(3, "Column", 0, 2, 1), op(4, "Eq", 2, 7, 1), op(5, "Rowid", 0, 3, 0), op(6, "ResultRow", 3, 1, 0), op(7, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[])), []);
        // `select id from calls where at < created`: two columns of one row.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 9, 0), op(3, "Column", 0, 4, 1), op(4, "Column", 0, 1, 2), op(5, "Ge", 2, 8, 1), op(6, "Rowid", 0, 3, 0), op(7, "ResultRow", 3, 1, 0), op(8, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[])), []);
    }

    #[test]
    fn a_sqlite_or_needs_an_index_on_each_branch_and_is_null_is_a_filter() {
        // `select id from calls where workspace_id = ?1 or status = ?2`: the first branch jumps into the body.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 11, 0), op(3, "Column", 0, 1, 1), op(4, "Eq", 2, 8, 1), op(5, "Column", 0, 3, 3), op(6, "Ne", 4, 10, 3), op(8, "Rowid", 0, 5, 0), op(9, "ResultRow", 5, 1, 0), op(10, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[("calls", &["workspace_id"])]))[0].columns, ["status", "workspace_id"]);
        assert_eq!(sqlite(&ops, &[], &sample(&[("calls", &["workspace_id", "status"])])), []);
        // `select id from calls where (workspace_id = ?1 or model = ?2) and status = ?3`, an index on status.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 13, 0), op(3, "Column", 0, 1, 1), op(4, "Eq", 2, 7, 1), op(5, "Column", 0, 2, 3), op(6, "Ne", 4, 12, 3), op(7, "Column", 0, 3, 5), op(8, "Ne", 6, 12, 5), op(9, "Rowid", 0, 7, 0), op(10, "ResultRow", 7, 1, 0), op(12, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[("calls", &["status"])])), []);
        assert_eq!(sqlite(&ops, &[], &sample(&[("calls", &["workspace_id"])])).len(), 1);
        // `… where (workspace_id <> ?1 or model = ?2) and status = ?3`, an index on model alone: its arm is optional.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 13, 0), op(3, "Column", 0, 1, 1), op(4, "Ne", 2, 7, 1), op(5, "Column", 0, 2, 3), op(6, "Ne", 4, 12, 3), op(7, "Column", 0, 3, 5), op(8, "Ne", 6, 12, 5), op(9, "Rowid", 0, 7, 0), op(10, "ResultRow", 7, 1, 0), op(12, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[("calls", &["model"])])).len(), 1);
        // `… where (workspace_id <> ?1 or model = ?2) and (status = ?3 or at = ?4)`, an index on model alone: the second OR is unserved.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 15, 0), op(3, "Column", 0, 1, 1), op(4, "Ne", 2, 7, 1), op(5, "Column", 0, 2, 3), op(6, "Ne", 4, 14, 3), op(7, "Column", 0, 3, 5), op(8, "Eq", 6, 11, 5), op(9, "Column", 0, 4, 7), op(10, "Ne", 8, 14, 7), op(11, "Rowid", 0, 9, 0), op(12, "ResultRow", 9, 1, 0), op(14, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[("calls", &["model"])])).len(), 1);
        assert_eq!(sqlite(&ops, &[], &sample(&[("calls", &["status", "at"])])), []);
        // `… where (workspace_id <> ?1 or model = ?2) and (status = ?3 or at < id)`: the second OR has an arm no index serves.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 16, 0), op(3, "Column", 0, 1, 1), op(4, "Ne", 2, 7, 1), op(5, "Column", 0, 2, 3), op(6, "Ne", 4, 15, 3), op(7, "Column", 0, 3, 5), op(8, "Eq", 6, 12, 5), op(9, "Column", 0, 4, 7), op(10, "Column", 0, 0, 8), op(11, "Ge", 8, 15, 7), op(12, "Rowid", 0, 9, 0), op(13, "ResultRow", 9, 1, 0), op(15, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[("calls", &["model"])])), []);
        // Without the AND's term, `… where workspace_id <> ?1 or model = ?2`: an OR no index serves.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 11, 0), op(3, "Column", 0, 1, 1), op(4, "Ne", 2, 7, 1), op(5, "Column", 0, 2, 3), op(6, "Ne", 4, 10, 3), op(7, "Rowid", 0, 7, 0), op(8, "ResultRow", 7, 1, 0), op(10, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[])), []);
        // `select c.id from calls p cross join calls c on c.at > p.at where p.id = ?1`: a self-join is two rows.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "OpenRead", 1, 5, 0), op(3, "SeekRowid", 0, 12, 1), op(4, "Rewind", 1, 12, 0), op(5, "Column", 1, 4, 2), op(6, "Column", 0, 4, 3), op(7, "Le", 3, 11, 2), op(8, "Rowid", 1, 4, 0), op(9, "ResultRow", 4, 1, 0), op(11, "Next", 1, 5, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[]))[0].message("SQLite"), "SQLite reads every row of calls: no index serves its join on at");
        // `select id from calls where status is null`.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 7, 0), op(3, "Column", 0, 3, 1), op(4, "NotNull", 1, 6, 0), op(5, "ResultRow", 1, 1, 0), op(6, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, &[], &sample(&[]))[0].message("SQLite"), "SQLite reads every row of calls: no index serves its filter on status");
    }

    #[test]
    fn each_sqlite_program_is_read_with_its_own_cursors() {
        // `delete from workspaces where id = ?1`, with `calls.workspace_id` a foreign key `on
        // delete cascade`: the statement's program counts the calls of the workspace on cursor 1,
        // and the cascade's program, listed after it from address 0, deletes them on cursor 0 and
        // looks a workspace up on cursor 1.
        let main = [op(0, "Init", 0, 15, 0), op(2, "OpenWrite", 0, 2, 0), op(3, "Variable", 1, 2, 0), op(4, "SeekRowid", 0, 14, 2), op(5, "Rowid", 0, 3, 0), op(6, "OpenRead", 1, 5, 0), op(7, "Rewind", 1, 12, 0), op(8, "Column", 1, 1, 4), op(9, "Ne", 3, 11, 4), op(10, "FkCounter", 0, 1, 0), op(11, "Next", 1, 8, 0), op(12, "Delete", 0, 1, 0), op(13, "Program", 3, 0, 5), op(14, "Halt", 0, 0, 0)];
        let cascade = [op(0, "Init", 0, 1, 0), op(1, "Null", 0, 1, 0), op(2, "OpenRead", 0, 5, 0), op(3, "Rewind", 0, 9, 0), op(4, "Column", 0, 1, 2), op(5, "Param", 0, 3, 0), op(6, "Ne", 3, 8, 2), op(7, "RowSetAdd", 1, 4, 0), op(8, "Next", 0, 4, 0), op(9, "OpenWrite", 0, 5, 0), op(10, "OpenRead", 1, 2, 0), op(11, "Halt", 0, 0, 0)];
        let listing: Vec<Op> = main.iter().chain(&cascade).cloned().collect();
        let host = sqlite(&listing, &[], &sample(&[]));
        assert_eq!(host.len(), 1);
        assert_eq!(host[0].message("SQLite"), "SQLite reads every row of calls: no index serves its filter on workspace_id");
        let key = |references: &str, lookup: Option<bool>| SqliteKey { columns: vec!["workspace_id".into()], references: references.into(), lookup };
        let said = |ops: &[Op], checks: &SqliteChecks| sqlite_reading(ops, Scope::WithKeys, || Ok::<_, ()>(vec![]), || Ok(checks.clone())).unwrap().iter().map(|s| s.message("SQLite")).collect::<Vec<_>>();
        let checks = |catalog, keys| SqliteChecks { catalog, foreign_keys: [("calls".to_string(), keys)].into_iter().collect(), ..Default::default() };
        let messages = |ops: &[Op], leading: &[(&str, &[&str])]| said(ops, &checks(sample(leading), vec![key("workspaces", None)]));
        // The statement's loop counts the calls against the key (`FkCounter`): the key's check,
        // named by its columns among calls' keys. The cascade's, alone, filters by the key it is passed.
        assert_eq!(messages(&listing, &[]), ["SQLite reads every row of calls: no index serves its foreign key to workspaces on workspace_id"]);
        assert_eq!(messages(&cascade, &[]), ["SQLite reads every row of calls: no index serves its filter on workspace_id"]);
        assert_eq!(messages(&listing, &[("calls", &["workspace_id"])]), Vec::<String>::new());
        // A check by columns no key of the table has is said as a filter.
        let unnamed = SqliteChecks { catalog: sample(&[]), ..Default::default() };
        assert_eq!(said(&main, &unnamed), ["SQLite reads every row of calls: no index serves its filter on workspace_id"]);
        // SQLite's word on whether an index serves the key's lookup decides, whatever index's
        // first column is the key's: one under another collation serves no check.
        let keyed = |keys: Vec<SqliteKey>| checks(sample(&[("calls", &["workspace_id"])]), keys);
        assert_eq!(said(&listing, &keyed(vec![key("workspaces", Some(false))])), ["SQLite reads every row of calls: no index serves its foreign key to workspaces on workspace_id"]);
        assert_eq!(said(&listing, &keyed(vec![key("workspaces", Some(true))])), Vec::<String>::new());
        // Two keys on the same column: the check is the key whose table the program opens, and
        // where it opens both, neither is named, and the index's first column decides.
        let two = checks(sample(&[]), vec![key("models", Some(false)), key("workspaces", Some(false))]);
        assert_eq!(said(&main, &two), ["SQLite reads every row of calls: no index serves its foreign key to workspaces on workspace_id"]);
        let opens_both: Vec<Op> = main[..1].iter().cloned().chain(std::iter::once(op(1, "OpenRead", 5, 4, 0))).chain(main[1..].iter().cloned()).collect();
        assert_eq!(said(&opens_both, &two), ["SQLite reads every row of calls: no index serves its filter on workspace_id"]);
        // A key names its table and columns in any case, and is said as the tables name them.
        let cased = keyed(vec![SqliteKey { columns: vec!["Workspace_ID".into()], references: "WORKSPACES".into(), lookup: Some(false) }]);
        assert_eq!(said(&main, &cased), ["SQLite reads every row of calls: no index serves its foreign key to workspaces on workspace_id"]);
    }

    #[test]
    fn a_postgres_plans_writes_are_its_modify_table_nodes_by_what_each_may_do_to_rows() {
        let write = |schema: &str, name: &str, deletes: bool, updates: bool| PgWrite { schema: schema.into(), name: name.into(), deletes, updates, any: false };
        let node = |operation: &str, name: &str, extra: Value| {
            let mut node = json!({"Node Type": "ModifyTable", "Operation": operation, "Relation Name": name, "Schema": "public", "Plans": [{"Node Type": "Seq Scan", "Relation Name": name, "Schema": "public"}]});
            node.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!([{"Plan": node}])
        };
        assert_eq!(postgres_writes(&node("Delete", "users", json!({})), true, false), [write("public", "users", true, false)]);
        assert_eq!(postgres_writes(&node("Update", "users", json!({})), false, true), [write("public", "users", false, true)]);
        // An insert updates only through its ON CONFLICT DO UPDATE, and a MERGE as its actions say.
        assert_eq!(postgres_writes(&node("Insert", "users", json!({})), false, false), []);
        assert_eq!(postgres_writes(&node("Insert", "users", json!({"Conflict Resolution": "NOTHING"})), false, true), []);
        assert_eq!(postgres_writes(&node("Insert", "users", json!({"Conflict Resolution": "UPDATE"})), false, true), [write("public", "users", false, true)]);
        assert_eq!(postgres_writes(&node("Merge", "users", json!({})), true, false), [write("public", "users", true, false)]);
        assert_eq!(postgres_writes(&node("Merge", "users", json!({})), false, false), []);
        // A partitioned table's partitions, the plan's targets, and a WITH query's write beneath a select.
        let parted = node("Delete", "orgs", json!({"Target Tables": [{"Relation Name": "orgs_1", "Schema": "public", "Alias": "orgs_1"}, {"Relation Name": "orgs_2", "Schema": "public", "Alias": "orgs_2"}]}));
        assert_eq!(postgres_writes(&parted, true, false), [write("public", "orgs", true, false), write("public", "orgs_1", true, false), write("public", "orgs_2", true, false)]);
        let nested = json!([{"Plan": {"Node Type": "CTE Scan", "Plans": [node("Delete", "users", json!({}))[0]["Plan"].clone(), node("Update", "users", json!({}))[0]["Plan"].clone()]}}]);
        assert_eq!(postgres_writes(&nested, true, true), [write("public", "users", true, true)]);
        // A rule's statements, planned beside the statement's own, which the statement's text
        // doesn't hold: an `UPDATE` a rule turns into a `DELETE` deletes.
        let ruled = json!([node("Insert", "users_log", json!({}))[0].clone(), node("Delete", "users", json!({}))[0].clone()]);
        assert_eq!(postgres_writes(&ruled, false, true), [write("public", "users", true, false)]);
        // A rule's update, in a statement whose text updates nothing, may set any column.
        let ruled = json!([node("Update", "users", json!({}))[0].clone(), node("Delete", "v", json!({}))[0].clone()]);
        assert_eq!(postgres_writes(&ruled, true, false), [PgWrite { any: true, ..write("public", "users", false, true) }, write("public", "v", true, false)]);
    }

    #[test]
    fn a_plan_of_a_keys_lookup_reads_its_table_whole_where_it_scans_it_or_an_index_its_condition_leaves_out() {
        let scan = |node: Value| json!([{"Plan": {"Node Type": "LockRows", "Plans": [node]}}]);
        assert!(postgres_reads_whole(&scan(json!({"Node Type": "Seq Scan", "Relation Name": "calls", "Schema": "public", "Alias": "x", "Disabled": true, "Filter": "($1 = x.status)"})), &catalog()));
        // An index whose first column the lookup compares, and one it reads end to end to filter,
        // whatever the filter compares, as through a cast.
        assert!(!postgres_reads_whole(&scan(json!({"Node Type": "Index Scan", "Index Name": "calls_workspace_id_at_idx", "Relation Name": "calls", "Schema": "public", "Alias": "x", "Index Cond": "(x.workspace_id = $1)"})), &catalog()));
        assert!(postgres_reads_whole(&scan(json!({"Node Type": "Index Only Scan", "Index Name": "calls_workspace_id_at_idx", "Relation Name": "calls", "Schema": "public", "Alias": "x", "Filter": "($1 = (x.status)::bpchar)"})), &catalog()));
    }

    #[test]
    fn a_foreign_keys_check_names_the_key_and_the_table_it_references() {
        let scan = Scan { table: "children".into(), alias: None, join: false, condition: None, columns: vec!["org_id".into(), "user_id".into()] };
        let scan = Finding { scan, foreign_key: Some("users".into()) };
        assert_eq!(scan.message("Postgres"), "Postgres reads every row of children: no index serves its foreign key to users on org_id, user_id");
        let mut analysis = reylo_engine_core::analysis::bare_of("delete from users", crate::Dialect::Postgres, Vec::new());
        Report { scans: vec![scan], ..Default::default() }.note(&mut analysis, "Postgres");
        assert!(is_note(&analysis.notes[0]), "{}", analysis.notes[0]);
    }

    #[test]
    fn a_sqlite_automatic_index_is_a_join_on_its_own_table_and_columns() {
        // `select c.id, m.provider from calls c join models m on m.name = c.model`, models unindexed: SQLite indexes models as it joins.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "OpenRead", 1, 4, 0), op(3, "Rewind", 0, 20, 0), op(4, "Once", 0, 12, 0), op(5, "OpenAutoindex", 2, 3, 0), op(6, "Rewind", 1, 12, 0), op(7, "Column", 1, 0, 1), op(8, "Column", 1, 1, 2), op(9, "MakeRecord", 1, 3, 4), op(10, "IdxInsert", 2, 4, 0), op(11, "Next", 1, 7, 0), op(13, "SeekGE", 2, 19, 5), op(18, "ResultRow", 6, 2, 0), op(19, "Next", 0, 4, 0)];
        let automatic = sqlite_automatic(&["SCAN c".into(), "SEARCH m USING AUTOMATIC COVERING INDEX (name=?)".into()]);
        assert_eq!(sqlite(&ops, &automatic, &sample(&[])).iter().map(|s| s.message("SQLite")).collect::<Vec<_>>(), ["SQLite reads every row of models: no index serves its join on name"]);
        // A trigger's program, listed after the statement's, takes the next list.
        let listing: Vec<Op> = ops.iter().chain(&ops).cloned().collect();
        let automatic = sqlite_automatic(&["SEARCH m USING AUTOMATIC COVERING INDEX (name=?)".into(), "TRIGGER t".into(), "SEARCH m USING AUTOMATIC COVERING INDEX (provider=?)".into()]);
        assert_eq!(sqlite(&listing, &automatic, &sample(&[])).iter().map(|s| s.message("SQLite")).collect::<Vec<_>>(), ["SQLite reads every row of models: no index serves its join on name", "SQLite reads every row of models: no index serves its join on provider"]);
    }

    /// A MySQL plan read through its stages, `tables` naming what the plan calls each table and
    /// `leading` the indexes of each.
    fn mysql_planned(plan: &Value, tables: &HashMap<String, (String, String)>, leading: &HashMap<(String, String), HashMap<String, String>>) -> Planned {
        mysql(plan, false).planned(&HashMap::from([(0, tables.iter().map(|(name, table)| (name.clone(), vec![table.clone()])).collect())]), leading)
    }

    #[test]
    fn a_mysql_plan_needs_the_catalog_only_for_a_table_it_reads_whole_by_a_condition_an_index_could_serve() {
        // A key lookup, a lookup through an index, a range, a table read whole by a condition no
        // index serves and one read whole with none: nothing to name or hold to an index.
        let settled = json!({"query_block": {"select_id": 1, "nested_loop": [
            {"table": {"table_name": "p", "access_type": "const", "key": "PRIMARY"}},
            {"table": {"table_name": "a", "access_type": "ref", "key": "by_name", "attached_condition": "(`s`.`a`.`name` = 'x')"}},
            {"table": {"table_name": "v", "access_type": "range", "attached_condition": "(`s`.`v`.`id` > 3)"}},
            {"table": {"table_name": "t", "access_type": "ALL", "attached_condition": "((`s`.`t`.`label` <> 'a') and (lower(`s`.`t`.`name`) = 'b') and (`s`.`a`.`id` = 1))"}},
            {"table": {"table_name": "u", "access_type": "ALL"}}
        ]}});
        let read = mysql(&settled, false);
        assert!(!read.reads_whole());
        assert_eq!(read.planned(&HashMap::new(), &HashMap::new()), Planned::default());
        // A plan cut short at a key lookup that found no row says so with nothing else to read.
        let cut = mysql(&json!({"query_block": {"select_id": 1, "message": "Impossible WHERE noticed after reading const tables"}}), false);
        assert!(!cut.reads_whole());
        assert_eq!(cut.planned(&HashMap::new(), &HashMap::new()).unchecked.as_deref(), Some("at a key lookup that found no row, so the tables joined after it weren't checked"));

        // Two blocks of a UNION, a derived table and a subquery each: the tables read whole, named
        // once each across databases, leaving out the derived table and the server's own.
        let plan = json!({"query_block": {"union_result": {"query_specifications": [
            {"query_block": {"nested_loop": [
                {"table": {"table_name": "p", "access_type": "ALL", "attached_condition": "((`s`.`p`.`topic` = 'a') and (`s`.`p`.`score` > 1))"}},
                {"table": {"table_name": "c", "access_type": "ALL", "attached_condition": "(`archive`.`c`.`post` = `s`.`p`.`id`)"}},
                {"table": {"table_name": "x", "access_type": "ALL", "attached_condition": "(`x`.`n` = 2)", "materialized_from_subquery": {"query_block": {"table": {"table_name": "posts", "access_type": "index", "attached_condition": "(`s`.`posts`.`author` = 1)"}}}}}
            ]}},
            {"query_block": {"table": {"table_name": "p", "access_type": "ALL", "attached_condition": "(`s`.`p`.`topic` = 'b')", "attached_subqueries": [
                {"query_block": {"table": {"table_name": "tables", "access_type": "ALL", "attached_condition": "(`information_schema`.`tables`.`table_name` = 'x')"}}},
                {"query_block": {"table": {"table_name": "é`x", "access_type": "ALL", "attached_condition": "(`s`.`é``x`.`n` = `s`.`p`.`id`)"}}}
            ]}}}
        ]}}});
        let aliases: HashMap<String, (String, String)> = [("p", "s", "posts"), ("posts", "s", "posts"), ("c", "archive", "calls"), ("calls", "archive", "calls"), ("tables", "information_schema", "tables"), ("é`x", "s", "café"), ("café", "s", "café")].into_iter().map(|(a, db, t)| (a.to_string(), (db.to_string(), t.to_string()))).collect();
        let read = mysql(&plan, false);
        assert!(read.reads_whole());
        let blocks = HashMap::from([(0, aliases.iter().map(|(name, table)| (name.clone(), vec![table.clone()])).collect())]);
        let named = read.tables(&blocks);
        assert_eq!(named, [("archive".to_string(), "calls".to_string()), ("s".to_string(), "café".to_string()), ("s".to_string(), "posts".to_string())]);
        // Indexes read for those tables alone plan as every table's do.
        let indexes = |pairs: &[(&str, &str, &str)]| -> HashMap<(String, String), HashMap<String, String>> {
            let mut out: HashMap<(String, String), HashMap<String, String>> = HashMap::new();
            for (db, table, column) in pairs {
                out.entry((db.to_string(), table.to_string())).or_default().insert(format!("by_{column}"), column.to_string());
            }
            out
        };
        let every = indexes(&[("s", "posts", "author"), ("s", "posts", "id"), ("archive", "calls", "id"), ("s", "authors", "post"), ("archive", "posts", "topic"), ("s", "café", "id")]);
        let only: HashMap<_, _> = every.clone().into_iter().filter(|(key, _)| named.contains(key)).collect();
        let planned = read.planned(&blocks, &only);
        assert_eq!(planned, mysql_planned(&plan, &aliases, &every));
        assert_eq!(planned.scans.iter().map(|s| s.message("MySQL")).collect::<Vec<_>>(), [
            "MySQL reads every row of posts: no index serves its filter on topic, score",
            "MySQL reads every row of calls: no index serves its join on post",
            "MySQL reads every row of posts: no index serves its filter on topic",
            "MySQL reads every row of café: no index serves its join on n",
        ]);
        assert_eq!(planned.scans[3].alias.as_deref(), Some("é`x"));
    }

    #[test]
    fn a_mysql_full_scan_is_reported_unless_an_index_starts_with_the_condition_and_an_implied_null_test_is_none() {
        let tables: HashMap<String, (String, String)> = [("m", "models"), ("c", "calls"), ("calls", "calls"), ("models", "models")].into_iter().map(|(a, t)| (a.into(), ("sample".into(), t.into()))).collect();
        let leading: HashMap<(String, String), HashMap<String, String>> = [("models", vec![("PRIMARY", "name")]), ("calls", vec![("PRIMARY", "id"), ("workspace_id", "workspace_id")])].into_iter().map(|(t, ks)| (("sample".to_string(), t.to_string()), ks.into_iter().map(|(k, c)| (k.to_string(), c.to_string())).collect())).collect();
        let plan = json!({"query_block": {"nested_loop": [
            {"table": {"table_name": "m", "access_type": "ALL", "possible_keys": ["PRIMARY"], "attached_condition": "(`sample`.`m`.`provider` = 'a')"}},
            {"table": {"table_name": "c", "access_type": "ALL", "attached_condition": "(`sample`.`c`.`model` = `sample`.`m`.`name`)"}}
        ]}});
        assert_eq!(mysql_planned(&plan, &tables, &leading).scans.iter().map(|s| s.message("MySQL")).collect::<Vec<_>>(), ["MySQL reads every row of models: no index serves its filter on provider", "MySQL reads every row of calls: no index serves its join on model"]);
        let served = json!({"query_block": {"table": {"table_name": "calls", "access_type": "index", "possible_keys": ["workspace_id"], "attached_condition": "(`sample`.`calls`.`workspace_id` > 'a')"}}});
        assert_eq!(mysql_planned(&served, &tables, &leading), Planned::default());
        let implied = json!({"query_block": {"table": {"table_name": "c", "access_type": "ALL", "attached_condition": "(`sample`.`c`.`model` is not null)"}}});
        assert_eq!(mysql_planned(&implied, &tables, &leading), Planned::default());
        let quoted = json!({"query_block": {"table": {"table_name": "calls", "access_type": "ALL", "attached_condition": "(`sample`.`calls`.`status` = '`x`.`y`')"}}});
        assert_eq!(mysql_planned(&quoted, &tables, &leading).scans[0].columns, ["status"]);
        // An OR one of whose branches no index serves, and a comparison no index serves.
        let or = json!({"query_block": {"table": {"table_name": "calls", "access_type": "ALL", "attached_condition": "((`sample`.`calls`.`workspace_id` = 1) or (`sample`.`calls`.`status` = 'a'))"}}});
        assert_eq!(mysql_planned(&or, &tables, &leading).scans[0].columns, ["workspace_id", "status"]);
        for condition in ["(`sample`.`calls`.`status` <> 'a')", "(lower(`sample`.`calls`.`status`) like 'a%')", "(`sample`.`calls`.`at` < `sample`.`calls`.`created`)", "((`sample`.`calls`.`status` = 'l''été') and (`sample`.`calls`.`id` = 1))"] {
            let plan = json!({"query_block": {"table": {"table_name": "calls", "access_type": "ALL", "attached_condition": condition}}});
            assert_eq!(mysql_planned(&plan, &tables, &leading), Planned::default(), "{condition}");
        }
        let null = json!({"query_block": {"table": {"table_name": "calls", "access_type": "ALL", "attached_condition": "(`sample`.`calls`.`deleted_at` is null)"}}});
        assert_eq!(mysql_planned(&null, &tables, &leading).scans[0].columns, ["deleted_at"]);
        // A table of another database is held to that database's indexes, which here are none.
        let mut elsewhere = tables.clone();
        elsewhere.insert("calls".into(), ("archive".into(), "calls".into()));
        let served = json!({"query_block": {"table": {"table_name": "calls", "access_type": "ALL", "attached_condition": "(`archive`.`calls`.`workspace_id` = 1)"}}});
        assert_eq!(mysql_planned(&served, &elsewhere, &leading).scans.len(), 1);
        assert_eq!(mysql_split("((`t`.`a` = 'l''été or x') or (`t`.`b` = 1))", " or "), ["(`t`.`a` = 'l''été or x')", "(`t`.`b` = 1)"]);
        // An OR nested in an AND needs an index on each of its branches.
        let nested = json!({"query_block": {"table": {"table_name": "calls", "access_type": "ALL", "attached_condition": "(((`sample`.`calls`.`workspace_id` = 1) or (`sample`.`calls`.`status` = 'a')) and (`sample`.`calls`.`at` > '2000-01-01'))"}}});
        assert_eq!(mysql_planned(&nested, &tables, &leading).scans.len(), 1);
        let cut = json!({"query_block": {"select_id": 1, "message": "no matching row in const table"}});
        assert!(mysql_planned(&cut, &tables, &leading).unchecked.is_some());
    }

    /// A plan in another version of explain's JSON than the first, which the session is set to for
    /// the plan, says it wasn't checked, rather than that it read nothing whole.
    #[test]
    fn a_mysql_plan_in_another_version_of_explains_json_is_unchecked() {
        // As MySQL 9.7 writes it, and as 8.4 writes a single table's delete, which it doesn't plan.
        let second = json!({"query": "/* select#1 */ select `s`.`t`.`id` AS `id` from `s`.`t` where (`s`.`t`.`n` = 'a')", "query_plan": {"inputs": [{"alias": "t", "operation": "Table scan on t", "table_name": "t", "access_type": "table", "schema_name": "s"}], "condition": "(s.t.n = 'a')", "operation": "Filter: (s.t.n = 'a')", "access_type": "filter", "filter_columns": ["s.t.n"]}, "query_type": "select", "json_schema_version": "2.0"});
        let unplanned = json!({"operation": "<not executable by iterator executor>", "query_type": "delete"});
        for plan in [second, unplanned] {
            let read = mysql(&plan, false);
            assert!(!read.reads_whole());
            assert_eq!(read.planned(&HashMap::new(), &HashMap::new()), Planned { scans: Vec::new(), unchecked: Some("in another version of explain's JSON than the first, which isn't read".to_string()), reads: None });
        }
    }

    /// Where the server compares table names without case, its plan names a table as the statement
    /// spells it, by its alias or its own name, and its condition and rewritten statement name it in
    /// lower case, as the catalog doesn't: each is compared as the server compares them, and the scan
    /// says the name as the statement spells it. Where it compares them with case, two names that
    /// differ only in case are two tables.
    #[test]
    fn mysql_names_compare_as_the_server_compares_them() {
        let rewritten = "/* select#1 */ select `s`.`mixedcase`.`id` AS `id` from `s`.`mixedcase` join `s`.`other` `O` where ((`s`.`mixedcase`.`n` = 'a') and (`s`.`o`.`k` = `s`.`mixedcase`.`id`))";
        let plan = json!({"query_block": {"select_id": 1, "nested_loop": [
            {"table": {"table_name": "MixedCase", "access_type": "ALL", "attached_condition": "(`s`.`mixedcase`.`n` = 'a')"}},
            {"table": {"table_name": "O", "access_type": "ALL", "attached_condition": "(`s`.`o`.`k` = `s`.`mixedcase`.`id`)"}}
        ]}});
        let aliases = mysql_aliases(rewritten, true);
        let read = mysql(&plan, true);
        assert_eq!(read.tables(&aliases), [("s".to_string(), "mixedcase".to_string()), ("s".to_string(), "other".to_string())]);
        // The catalog names a table as it was made, and its key is read as the server compares it.
        let leading: HashMap<(String, String), HashMap<String, String>> = [("S", "Other", "by_id", "id")].into_iter().map(|(db, t, k, c)| ((mysql_name(db, true), mysql_name(t, true)), HashMap::from([(k.to_string(), c.to_string())]))).collect();
        let planned = read.planned(&aliases, &leading);
        assert_eq!(planned.scans.iter().map(|s| (s.message("MySQL"), s.named().to_string())).collect::<Vec<_>>(), [("MySQL reads every row of MixedCase: no index serves its filter on n".to_string(), "MixedCase".to_string()), ("MySQL reads every row of other: no index serves its join on k".to_string(), "O".to_string())]);
        assert!(!mysql(&plan, false).reads_whole());
        assert_eq!(mysql_name("Café_É", true), "café_é");
        // A capital MySQL's own case table leaves as it is: the catalog is asked by the name as
        // MySQL wrote it, and its answer is read as every other name is.
        let rewritten = "/* select#1 */ select `s`.`ẞtrasse`.`id` AS `id` from `s`.`ẞtrasse` where (`s`.`ẞtrasse`.`n` = 1)";
        let plan = json!({"query_block": {"select_id": 1, "table": {"table_name": "ẞTRASSE", "access_type": "ALL", "attached_condition": "(`s`.`ẞtrasse`.`n` = 1)"}}});
        let (aliases, read) = (mysql_aliases(rewritten, true), mysql(&plan, true));
        assert_eq!(read.tables(&aliases), [("s".to_string(), "ẞtrasse".to_string())]);
        let indexed = HashMap::from([((mysql_name("S", true), mysql_name("ẞTRASSE", true)), HashMap::from([("by_n".to_string(), "n".to_string())]))]);
        assert_eq!(read.planned(&aliases, &indexed), Planned::default());
        // A WITH query MySQL materializes, named as the table it reads but for case, is no table of
        // the catalog's.
        let with = json!({"query_block": {"select_id": 1, "table": {"table_name": "Posts", "access_type": "ALL", "attached_condition": "(`posts`.`topic` = 'a')", "materialized_from_subquery": {"query_block": {"select_id": 2, "table": {"table_name": "posts", "access_type": "ALL", "attached_condition": "(`s`.`posts`.`score` > 1)"}}}}}});
        let aliases = mysql_aliases("with `posts` as (/* select#2 */ select `s`.`posts`.`id` AS `id` from `s`.`posts` where (`s`.`posts`.`score` > 1)) /* select#1 */ select `posts`.`id` AS `id` from `posts` where (`posts`.`topic` = 'a')", true);
        assert_eq!(mysql(&with, true).planned(&aliases, &HashMap::new()).scans.iter().map(|s| s.message("MySQL")).collect::<Vec<_>>(), ["MySQL reads every row of posts: no index serves its filter on score"]);
    }

    #[test]
    fn mysqls_rewritten_statement_names_each_alias() {
        let aliases = mysql_aliases("/* select#1 */ select `m`.`provider` AS `provider`,count(0) AS `count(*)` from `sample`.`models` `m` join `archive`.`calls` `c` where ((`c`.`model` = `m`.`name`) and (`m`.`provider` = '0')) group by `m`.`provider`", false);
        assert_eq!(aliases[&1].get("m"), Some(&vec![("sample".to_string(), "models".to_string())]));
        assert_eq!(aliases[&1].get("c"), Some(&vec![("archive".to_string(), "calls".to_string())]));
        let group = mysql_aliases("/* select#1 */ select `c`.`id` AS `id` from `sample`.`calls` `c` left join (`sample`.`peers` `p` join `sample`.`tailtab` `t`) on(((`t`.`id` = `p`.`id`) and (`p`.`label` = 'active'))) where true", false);
        assert_eq!(group[&1].get("p"), Some(&vec![("sample".to_string(), "peers".to_string())]));
        let bare = mysql_aliases("/* select#1 */ select `sample`.`calls`.`id` AS `id` from `sample`.`calls` where (`sample`.`calls`.`status` = '0')", false);
        assert_eq!(bare[&1].len(), 1);
        assert_eq!(bare[&1].get("calls"), Some(&vec![("sample".to_string(), "calls".to_string())]));
    }

    /// A name a UNION's blocks give two tables is each block's own: a block opens at its
    /// `/* select#N */`, and a string's parenthesis or backquote is none of its text.
    #[test]
    fn a_mysql_name_two_query_blocks_give_two_tables_is_each_blocks_own() {
        let rewritten = "/* select#1 */ select `p`.`id` AS `id` from `s`.`posts` `p` where (`s`.`p`.`topic` = 'a(`b\\') or') union all /* select#2 */ select `p`.`id` AS `id` from `x`.`posts` `p` where (`x`.`p`.`topic` = 'b')";
        let aliases = mysql_aliases(rewritten, false);
        assert_eq!((aliases[&1].get("p"), aliases[&2].get("p")), (Some(&vec![("s".to_string(), "posts".to_string())]), Some(&vec![("x".to_string(), "posts".to_string())])));
        let plan = json!({"query_block": {"union_result": {"query_specifications": [
            {"query_block": {"select_id": 1, "table": {"table_name": "p", "access_type": "ALL", "attached_condition": "(`s`.`p`.`topic` = 'a(`b\\') or')"}}},
            {"query_block": {"select_id": 2, "table": {"table_name": "p", "access_type": "ALL", "attached_condition": "(`x`.`p`.`topic` = 'b')"}}}
        ]}}});
        // The other database's posts has an index on topic; this one's has none.
        let leading = HashMap::from([(("x".to_string(), "posts".to_string()), HashMap::from([("by_topic".to_string(), "topic".to_string())]))]);
        let read = mysql(&plan, false);
        assert_eq!(read.tables(&aliases), [("s".to_string(), "posts".to_string()), ("x".to_string(), "posts".to_string())]);
        let planned = read.planned(&aliases, &leading);
        assert_eq!(planned.scans.iter().map(|s| s.message("MySQL")).collect::<Vec<_>>(), ["MySQL reads every row of posts: no index serves its filter on topic"]);
        // Where the server compares names without case, one table's name and another's alias in
        // another block are one name.
        let rewritten = "/* select#1 */ select `s`.`foo`.`id` AS `id` from `s`.`foo` where (`s`.`foo`.`n` = 1) union all /* select#2 */ select `foo`.`id` AS `id` from `s`.`archive` `foo` where (`s`.`foo`.`n` = 1)";
        let plan = json!({"query_block": {"union_result": {"query_specifications": [
            {"query_block": {"select_id": 1, "table": {"table_name": "Foo", "access_type": "ALL", "attached_condition": "(`s`.`foo`.`n` = 1)"}}},
            {"query_block": {"select_id": 2, "table": {"table_name": "foo", "access_type": "ALL", "attached_condition": "(`s`.`foo`.`n` = 1)"}}}
        ]}}});
        let leading = HashMap::from([(("s".to_string(), "archive".to_string()), HashMap::from([("by_n".to_string(), "n".to_string())]))]);
        let planned = mysql(&plan, true).planned(&mysql_aliases(rewritten, true), &leading);
        assert_eq!(planned.scans.iter().map(|s| s.message("MySQL")).collect::<Vec<_>>(), ["MySQL reads every row of Foo: no index serves its filter on n"]);
        // A subquery merged into the outer block as a semijoin, its alias naming its table as the
        // outer one is named: the plan names both alike, so neither is held to an index, and the
        // plan says so. A table the block names once is read as before.
        let rewritten = "/* select#1 */ select `s`.`foo`.`id` AS `id` from `s`.`foo` semi join (`s`.`archive` `foo`) join `s`.`other` where ((`s`.`foo`.`n` = 1) and (`s`.`other`.`k` = 2))";
        let plan = json!({"query_block": {"select_id": 1, "nested_loop": [
            {"table": {"table_name": "Foo", "access_type": "ALL", "attached_condition": "(`s`.`foo`.`n` = 1)"}},
            {"table": {"table_name": "foo", "access_type": "ALL", "attached_condition": "(`s`.`foo`.`n` = `s`.`foo`.`id`)"}},
            {"table": {"table_name": "other", "access_type": "ALL", "attached_condition": "(`s`.`other`.`k` = 2)"}}
        ]}});
        let planned = mysql(&plan, true).planned(&mysql_aliases(rewritten, true), &leading);
        assert_eq!(planned.scans.iter().map(|s| s.message("MySQL")).collect::<Vec<_>>(), ["MySQL reads every row of other: no index serves its filter on k"]);
        assert_eq!(planned.unchecked.as_deref(), Some("at a table named as another is, so that table wasn't checked"));
        // In two databases, the plan's own condition tells them apart.
        let rewritten = rewritten.replace("(`s`.`archive` `foo`)", "(`x`.`archive` `foo`)");
        let planned = mysql(&plan, true).planned(&mysql_aliases(&rewritten, true), &leading);
        assert_eq!((planned.scans.len(), planned.unchecked), (2, None));
        // An update's subquery, merged into it, whose table MySQL's rewritten statement leaves out:
        // its name binds only the update's own table, in another database than the plan's.
        let rewritten = "update `history`.`foo` set `history`.`foo`.`n` = 1 where (`history`.`foo`.`id` = `sample`.`foo`.`id`)";
        let plan = json!({"query_block": {"select_id": 1, "nested_loop": [
            {"table": {"table_name": "Foo", "access_type": "ALL", "attached_condition": "(`sample`.`foo`.`n` = 1)"}},
            {"table": {"update": true, "table_name": "Foo", "access_type": "eq_ref"}}
        ]}});
        let indexed = HashMap::from([(("history".to_string(), "foo".to_string()), HashMap::from([("by_n".to_string(), "n".to_string())]))]);
        let planned = mysql(&plan, true).planned(&mysql_aliases(rewritten, true), &indexed);
        assert_eq!((planned.scans.len(), planned.unchecked.as_deref()), (0, Some("at a table named as another is, so that table wasn't checked")));
        // A condition that names the table in two databases, as a merged subquery's comparison
        // with the table a delete writes does; and a name only a block the table isn't read in
        // binds, a subquery's alias in the update's select list.
        let cases = [
            ("delete from `history`.`foo` where (`sample`.`foo`.`n` = `history`.`foo`.`x`)", json!({"query_block": {"select_id": 1, "nested_loop": [
                {"table": {"delete": true, "table_name": "Foo", "access_type": "ALL"}},
                {"table": {"table_name": "Foo", "access_type": "ALL", "attached_condition": "(`sample`.`foo`.`n` = `history`.`foo`.`x`)"}}
            ]}})),
            ("update `history`.`foo` set `history`.`foo`.`n` = (/* select#2 */ select max(`sample`.`foo`.`n`) from `sample`.`archive` `foo`) where (`history`.`foo`.`id` = `sample`.`foo`.`id`)", json!({"query_block": {"select_id": 1, "nested_loop": [
                {"table": {"table_name": "Foo", "access_type": "ALL", "attached_condition": "(`sample`.`foo`.`n` = 1)"}},
                {"table": {"update": true, "table_name": "Foo", "access_type": "eq_ref"}}
            ], "select_list_subqueries": [{"query_block": {"select_id": 2, "table": {"table_name": "Foo", "access_type": "index"}}}]}})),
        ];
        let indexed = HashMap::from([(("sample".to_string(), "archive".to_string()), HashMap::from([("by_n".to_string(), "n".to_string())])), (("history".to_string(), "foo".to_string()), HashMap::from([("by_n".to_string(), "n".to_string())]))]);
        for (rewritten, plan) in cases {
            let planned = mysql(&plan, true).planned(&mysql_aliases(rewritten, true), &indexed);
            assert_eq!((planned.scans.len(), planned.unchecked.as_deref()), (0, Some("at a table named as another is, so that table wasn't checked")), "{rewritten}");
        }
        // A merged subquery's table aliased as the table an update writes is: the rewritten
        // statement's one binding of that name is the written table's.
        let rewritten = "update `s`.`archive` `a` set `a`.`x` = 1 where (`a`.`id` = `s`.`a`.`id`)";
        let plan = json!({"query_block": {"select_id": 1, "nested_loop": [
            {"table": {"table_name": "A", "access_type": "ALL", "attached_condition": "(`s`.`a`.`n` = 1)"}},
            {"table": {"update": true, "table_name": "a", "access_type": "eq_ref"}}
        ]}});
        let indexed = HashMap::from([(("s".to_string(), "archive".to_string()), HashMap::from([("by_n".to_string(), "n".to_string())]))]);
        let planned = mysql(&plan, true).planned(&mysql_aliases(rewritten, true), &indexed);
        assert_eq!((planned.scans.len(), planned.unchecked.as_deref()), (0, Some("at a table named as another is, so that table wasn't checked")));
        // The table an insert writes, written before its select's block, shares no block with the
        // table it reads; and an update's own table, with no block of its own in the text, is
        // found by the plan's.
        for (rewritten, plan) in [
            ("insert into `history`.`foo` /* select#1 */ select `sample`.`foo`.`id` AS `id`,`sample`.`foo`.`n` AS `n` from `sample`.`foo` where (`sample`.`foo`.`n` = 1)", json!({"query_block": {"select_id": 1, "nested_loop": [{"table": {"insert": true, "table_name": "foo", "access_type": "ALL"}}, {"table": {"table_name": "foo", "access_type": "ALL", "attached_condition": "(`sample`.`foo`.`n` = 1)"}}]}})),
            ("update `sample`.`foo` set `sample`.`foo`.`n` = 2 where ((`sample`.`foo`.`n` = 1) and exists(/* select#2 */ select 1 from `history`.`foo` where (`history`.`foo`.`id` = `sample`.`foo`.`id`)))", json!({"query_block": {"select_id": 1, "table": {"update": true, "table_name": "foo", "access_type": "ALL", "attached_condition": "(`sample`.`foo`.`n` = 1)", "attached_subqueries": [{"query_block": {"select_id": 2, "table": {"table_name": "foo", "access_type": "eq_ref"}}}]}}})),
        ] {
            let planned = mysql(&plan, false).planned(&mysql_aliases(rewritten, false), &HashMap::new());
            assert_eq!((planned.scans.iter().map(|s| s.message("MySQL")).collect::<Vec<_>>(), planned.unchecked), (vec!["MySQL reads every row of foo: no index serves its filter on n".to_string()], None), "{rewritten}");
        }
    }

    #[test]
    fn is_note_matches_only_scan_notes() {
        for dialect in [crate::Dialect::Postgres, crate::Dialect::Mysql, crate::Dialect::Sqlite] {
            let db = dialect.title();
            let mut analysis = reylo_engine_core::analysis::bare_of("select 1", dialect, Vec::new());
            let scan = Scan { table: "calls".into(), alias: None, join: false, condition: Some("status = :status".into()), columns: vec![] };
            note(&mut analysis, &[scan], db);
            assert_eq!(analysis.notes.len(), 1);
            assert!(is_note(&analysis.notes[0]), "{}", analysis.notes[0]);
        }
        assert!(!is_note("Statement nests past the depth limit; columns are typed nullable and cardinality as many."));
        assert!(!is_note("MySQL json_table collation note."));
    }
}
