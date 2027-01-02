//! The reads a Postgres plan makes of each table, and the conditions every row of each read meets
//! (`capabilities.reads`), as Postgres's own plan of the statement states them: it attaches each
//! condition on one table to the scan of it, through a join's equalities, a subquery it pulled up
//! and a view it expanded.
//!
//! The missing-index lint ([`crate::scans`]) reads the same plan for advice, where a plan it can't
//! read costs a warning. A read here is a claim another check may rest on, so what the plan leaves
//! in doubt is left out: a listed condition holds of every row of its read, and one that isn't
//! listed may hold all the same. Above all, a plan writes the value a union gives as the one its first
//! query does ([`Unions`]).

use crate::scans::{written, PgCatalog};
use reylo_engine_core::api::Analysis;
use reylo_engine_core::types::{CapabilityTables, Condition, TableRead};
use reylo_engine_postgres::analyze::analyze;
use reylo_engine_postgres::conditions::{comparison, Side};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Each read of a table in a Postgres plan, the same read twice (a partition each, under their
/// partitioned table) as one. A row an INSERT's `on conflict do update` changes is read by no
/// scan, only through the conflict, so it is a read too, under the conflict's own condition. None
/// where a node reads tables it doesn't name: an extension's custom scan (Citus, TimescaleDB) or
/// a foreign join or aggregate a foreign data wrapper sends to its server, whose reads are not here.
/// The plan is of the statement analyzed as `analysis`.
pub fn postgres(plan: &Value, analysis: &Analysis, placeholders: &HashMap<String, String>, catalog: &PgCatalog) -> Option<Vec<TableRead>> {
    let root = plan.get(0).and_then(|p| p.get("Plan")).unwrap_or(plan);
    if unnamed(root) {
        return None;
    }
    let mut computed = HashSet::new();
    subquery_results(root, &mut computed);
    let unites = std::cell::LazyCell::new(|| unites(analysis, plan, catalog));
    let unions = Unions::of(root, &|node| partitions(node, catalog) && !*unites);
    let mut out = Vec::new();
    walk(root, &Context { placeholders, catalog, computed, unions }, &mut out);
    Some(out)
}

/// Whether a node of the plan reads tables it doesn't name ([`postgres`]).
fn unnamed(node: &Value) -> bool {
    let reads_unnamed = match node["Node Type"].as_str() {
        Some("Custom Scan") => true,
        Some("Foreign Scan") => node["Relation Name"].is_null(),
        _ => false,
    };
    reads_unnamed || children(node).iter().any(unnamed)
}

struct Context<'c> {
    placeholders: &'c HashMap<String, String>,
    catalog: &'c PgCatalog,
    /// Each `$n` that is a subquery's result in this plan ([`subquery_results`]).
    computed: HashSet<String>,
    unions: Unions,
}

/// The unions of a plan: the nodes that put the rows of several queries together, as an Append or a
/// SetOp does, but for an Append of one table's partitions ([`partitions`]).
///
/// Postgres writes a value that reaches a condition through one as its first query's expression for
/// it, whichever query's the value is. Where that is a column, the condition names a table of that
/// first query. Where it is anything else, it stands in parentheses of its own, which tell `org_id =
/// ($1)`, of `org_id in (select $1 union all select parent_id …)`, from the statement's own `org_id =
/// $1` ([`computed`]). And a correlated subquery of a union's rows is written once, under its first
/// query, with what that one gives it, a parameter in no parentheses.
#[derive(Default)]
struct Unions {
    /// How many there are.
    count: usize,
    /// Each alias of the plan, with where it stands.
    aliases: HashMap<String, Place>,
    /// The correlated subqueries a query other than the one each is written under runs too.
    shared: HashSet<String>,
}

/// Where a node stands: each union it is under, with which of its queries it is in, and the
/// subqueries around it, each by the name its plan has (`SubPlan 1`).
#[derive(Clone, Default)]
struct Place {
    within: Vec<(usize, usize)>,
    subqueries: Vec<String>,
}

impl Unions {
    /// Those of the plan, where `partitions` says which Append is a partitioned table's.
    fn of(root: &Value, partitions: &dyn Fn(&Value) -> bool) -> Unions {
        let mut unions = Unions::default();
        let (mut written, mut run) = (HashMap::new(), Vec::new());
        unions.read(root, partitions, &mut Place::default(), &mut written, &mut run);
        unions.shared = run.into_iter().filter(|(name, by)| written.get(name).is_some_and(|under: &Vec<_>| under.iter().any(|query| !by.contains(query)))).map(|(name, _)| name).collect();
        unions
    }

    /// Reads a node into `aliases`, each correlated subquery into `written` with the queries it is
    /// written under, and each node that runs one into `run` with those it is under.
    fn read(&mut self, node: &Value, partitions: &dyn Fn(&Value) -> bool, place: &mut Place, written: &mut HashMap<String, Vec<(usize, usize)>>, run: &mut Vec<(String, Vec<(usize, usize)>)>) {
        let subquery = node["Subplan Name"].as_str().filter(|name| name.starts_with("SubPlan ")).map(|name| name.split(" (").next().unwrap_or(name));
        if let Some(name) = subquery {
            written.insert(name.to_string(), place.within.clone());
            place.subqueries.push(name.to_string());
        }
        if let Some(alias) = node["Alias"].as_str() {
            self.aliases.entry(alias.to_string()).or_insert_with(|| place.clone());
        }
        let texts = node.as_object().into_iter().flatten().filter(|(key, _)| *key != "Subplan Name").flat_map(|(_, value)| value.as_str().into_iter().chain(value.as_array().into_iter().flatten().filter_map(Value::as_str)));
        run.extend(texts.flat_map(correlated).map(|name| (name, place.within.clone())));
        let union = matches!(node["Node Type"].as_str(), Some("Append" | "Merge Append" | "SetOp" | "Recursive Union")) && !partitions(node);
        let id = self.count;
        self.count += usize::from(union);
        for (query, child) in children(node).iter().enumerate() {
            if union {
                place.within.push((id, query));
            }
            self.read(child, partitions, place, written, run);
            if union {
                place.within.pop();
            }
        }
        if subquery.is_some() {
            place.subqueries.pop();
        }
    }

    /// Whether a condition on the scan `alias` may hold one query's value written for several's.
    fn first_of_several(&self, conjunct: &str, alias: &str) -> bool {
        if self.count == 0 {
            return false;
        }
        let Some(own) = self.aliases.get(alias) else { return true };
        // A name of a scan in another query of a union than this one's.
        let others = || self.aliases.iter().filter(|(other, _)| *other != alias && names(conjunct, other));
        if others().any(|(_, place)| place.within.iter().any(|query| !own.within.contains(query))) {
            return true;
        }
        // What a subquery that several of a union's queries run is given by the first of them.
        if let Some(shared) = own.subqueries.iter().find(|name| self.shared.contains(*name)) {
            return parameters(conjunct).next().is_some() || computed(conjunct) || others().any(|(_, place)| !place.subqueries.contains(shared));
        }
        // A union the scan is no part of, whose values it may be looked up by.
        (0..self.count).any(|union| own.within.iter().all(|(within, _)| *within != union)) && computed(conjunct)
    }
}

/// Whether a condition holds a value another node of the plan computed, which Postgres writes in
/// parentheses it writes nothing else in: `($1)`, `(5)`, `(lower($1))`, `(($1 + 1))`. Its own are
/// around a call's arguments, a cast's operand, an array an `ANY` compares with, and an expression of
/// an operator.
fn computed(condition: &str) -> bool {
    let mut open = Vec::new();
    let mut quote = None::<char>;
    for (i, c) in condition.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => open.push(i),
            (None, ')') => {
                let Some(start) = open.pop() else { return true };
                let (before, inside, after) = (&condition[..start], &condition[start + 1..i], &condition[i + 1..]);
                let listed = before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '"')) || before.ends_with("ANY ") || before.ends_with("ALL ") || after.starts_with("::");
                if unwrapped_text(inside) != inside || (!listed && !operates(inside)) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Whether an expression's outermost part is an operator's or a subquery's (`a + b`, `x IS NULL`,
/// `SubPlan 1`), and no call, value, cast or CASE.
fn operates(expression: &str) -> bool {
    const WORDS: &[&str] = &["AND", "OR", "NOT", "IS", "COLLATE", "SubPlan", "InitPlan"];
    let (mut depth, mut quote, mut start) = (0i32, None::<char>, 0usize);
    let mut words = Vec::new();
    for (i, c) in expression.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(' | '[') => depth += 1,
            (None, ')' | ']') => depth -= 1,
            (None, ' ') if depth == 0 => {
                words.push(&expression[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    words.push(&expression[start..]);
    let operator = |word: &&str| WORDS.contains(word) || word.starts_with("OPERATOR(") || (!word.is_empty() && word.chars().all(|c| "+-*/<>=~!@#%^&|`?".contains(c)));
    words[0] != "CASE" && words.iter().any(operator)
}

/// Whether the statement may hold a set operation: it writes one, or names a relation its plan
/// doesn't read, as a view is, which may.
fn unites(analysis: &Analysis, plan: &Value, catalog: &PgCatalog) -> bool {
    let (Some(CapabilityTables::Named(tables)), Ok(parsed)) = (analysis.capabilities.as_ref().map(|c| &c.tables), analyze(&analysis.rewritten.sql)) else { return true };
    let read: HashSet<String> = crate::scans::postgres_relations(plan).iter().flat_map(|(schema, relation)| [qualified(schema, relation), label(schema, relation, catalog)]).collect();
    let named = |table: &str| parsed.named.iter().chain(&parsed.write_set).any(|name| table.strip_suffix(name.as_str()).is_some_and(|schema| schema.is_empty() || schema.ends_with('.')));
    parsed.has_set_op || tables.keys().any(|table| !read.contains(table) && named(table))
}

/// Whether an Append reads partitions of one table alone, which give each of its columns from the
/// same column of theirs: in a statement that [`unites`] nothing, since a union of partitions named
/// one by one, or of one table twice, may give a subquery another column of each, unsaid.
fn partitions(node: &Value, catalog: &PgCatalog) -> bool {
    fn read(node: &Value, catalog: &PgCatalog) -> Option<(String, String)> {
        match (node["Schema"].as_str(), node["Relation Name"].as_str()) {
            (Some(schema), Some(relation)) => Some((label(schema, relation, catalog), node["Alias"].as_str().unwrap_or(relation).to_string())),
            _ if matches!(node["Node Type"].as_str(), Some("Sort" | "Incremental Sort" | "Materialize" | "Gather" | "Gather Merge")) => children(node).iter().find_map(|child| read(child, catalog)),
            _ => None,
        }
    }
    let mut tables = children(node).iter().filter(|child| child["Parent Relationship"] != "InitPlan").map(|child| {
        let (table, alias) = read(child, catalog)?;
        Some((table, child["Output"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|column| unqualified(column, &alias)).collect::<Vec<_>>()))
    });
    let Some(Some(first)) = tables.next() else { return false };
    tables.all(|table| table.as_ref() == Some(&first))
}

/// The correlated subqueries a text of the plan runs (`(SubPlan 1)`): one written `hashed SubPlan 1`
/// is run once, and given nothing.
fn correlated(text: &str) -> Vec<String> {
    let runs = text.match_indices("SubPlan ").filter(|(at, _)| !text[..*at].ends_with("hashed "));
    runs.map(|(at, name)| format!("{name}{}", text[at + name.len()..].chars().take_while(|c| !c.is_whitespace() && *c != ')').collect::<String>())).collect()
}

/// Whether a condition names a column by the alias. A string that holds its name counts as one.
fn names(condition: &str, alias: &str) -> bool {
    let names = [format!("\"{}\".", alias.replace('"', "\"\"")), format!("{alias}.")];
    names.iter().any(|name| condition.match_indices(name.as_str()).any(|(at, _)| !condition[..at].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '"' | '.' | '$'))))
}

/// A table as `capabilities.tables` names it. A partition is read as its partitioned table, whose
/// rows it holds, even where the statement names the partition itself.
fn label(schema: &str, relation: &str, catalog: &PgCatalog) -> String {
    let own = (schema.to_string(), relation.to_string());
    let (schema, relation) = catalog.roots.get(&own).filter(|root| **root != own).map_or((schema, relation), |(s, r)| (s.as_str(), r.as_str()));
    qualified(schema, relation)
}

fn qualified(schema: &str, relation: &str) -> String {
    format!("{}.{}", identifier(schema), identifier(relation))
}

fn children(node: &Value) -> &[Value] {
    node["Plans"].as_array().map(Vec::as_slice).unwrap_or_default()
}

/// Each `$n` the plan gives a subquery's result. Before Postgres 17 a plan writes the result of an
/// uncorrelated subquery as it writes the statement's own parameters (`InitPlan 1 (returns $1)`),
/// so a condition on such a `$1` may compare either, and is left out.
fn subquery_results(node: &Value, out: &mut HashSet<String>) {
    if let Some((_, returns)) = node["Subplan Name"].as_str().and_then(|name| name.split_once("(returns ")) {
        out.extend(returns.trim_end_matches(')').split(',').map(|n| n.trim().to_string()));
    }
    children(node).iter().for_each(|child| subquery_results(child, out));
}

fn walk(node: &Value, context: &Context, out: &mut Vec<TableRead>) {
    if let (Some(schema), Some(relation)) = (node["Schema"].as_str(), node["Relation Name"].as_str()) {
        let keys: Option<&[&str]> = match (node["Node Type"].as_str(), node["Conflict Resolution"].as_str()) {
            // The node of the table a statement writes reads nothing but the row a conflict finds:
            // the rows an UPDATE, a DELETE or a MERGE changes are read by the scan beneath it.
            (Some("ModifyTable"), None | Some("NOTHING")) => None,
            (Some("ModifyTable"), Some(_)) => Some(&["Conflict Filter"]),
            _ => Some(&["Index Cond", "Recheck Cond", "Filter"]),
        };
        if let Some(keys) = keys {
            let alias = node["Alias"].as_str().unwrap_or(relation);
            let key = |name: &str| (schema.to_string(), name.to_string());
            let predicates = indexes_read(node).into_iter().filter_map(|index| context.catalog.predicates.get(&key(index)).map(String::as_str));
            let mut conditions: Vec<Condition> = Vec::new();
            for conjunct in keys.iter().filter_map(|k| node[*k].as_str()).chain(predicates).flat_map(conjuncts) {
                if parameters(&conjunct).any(|n| context.computed.contains(n)) || context.unions.first_of_several(&conjunct, alias) {
                    continue;
                }
                let condition = condition(&conjunct, alias, context.placeholders);
                if !conditions.contains(&condition) {
                    conditions.push(condition);
                }
            }
            let read = TableRead { table: label(schema, relation, context.catalog), conditions };
            if !out.contains(&read) {
                out.push(read);
            }
        }
    }
    children(node).iter().for_each(|child| walk(child, context, out));
}

/// A name as a label writes it, and so as `capabilities.tables` does: bare where it is lowercase
/// letters, digits and underscores not starting with a digit, else quoted.
fn identifier(name: &str) -> String {
    let bare = name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !name.starts_with(|c: char| c.is_ascii_digit());
    if bare { name.to_string() } else { format!("\"{}\"", name.replace('"', "\"\"")) }
}

/// Each `$n` of a condition, outside its strings and quoted names.
fn parameters(condition: &str) -> impl Iterator<Item = &str> {
    let mut quote = None::<char>;
    condition.char_indices().filter_map(move |(i, c)| {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            (None, '$') => {
                let digits = condition[i + 1..].bytes().take_while(u8::is_ascii_digit).count();
                return (digits > 0).then(|| &condition[i..i + 1 + digits]);
            }
            _ => {}
        }
        None
    })
}

/// One conjunct of the conditions of a read of the table named `alias`: its text, and the
/// comparison it is where it compares one of the table's columns.
fn condition(conjunct: &str, alias: &str, placeholders: &HashMap<String, String>) -> Condition {
    let own = |text: &str| unqualified(&written(text, placeholders), alias);
    let mut condition = Condition { sql: column_first(&own(conjunct)), ..Default::default() };
    let Some((column, op, operand)) = own_comparison(conjunct, alias) else { return condition };
    condition.column = Some(column);
    condition.op = Some(op);
    match operand {
        None => {}
        // A parameter by the name the statement's descriptor gives it: `org_id` of `:org_id`, `1` of `$1`.
        Some((Side::Param(n), _)) => {
            let number = format!("${n}");
            let written = placeholders.get(&number).unwrap_or(&number);
            condition.param = Some(written.strip_prefix([':', '$']).unwrap_or(written).to_string());
        }
        // Anything else as the condition writes it, a quoted name keeping its quotes.
        Some((_, text)) => condition.value = Some(own(&text)),
    }
    condition
}

/// The column of the table named `alias` a condition compares, the operator with that column on
/// its left, and what it is compared with: `$1 = i.org_id` is `org_id`, `=` and `$1`. None where
/// the condition is no comparison of one of the table's columns, or one whose operator has no
/// mirror to put the column first with.
fn own_comparison(conjunct: &str, alias: &str) -> Option<(String, String, Option<(Side, String)>)> {
    let c = comparison(conjunct)?;
    let own = |side: &Side| match side {
        Side::Column { qualifier, name } if qualifier.as_deref().is_none_or(|q| q == alias) => Some(name.clone()),
        _ => None,
    };
    if let Some(column) = own(&c.left) {
        return Some((column, c.op, c.right.zip(c.right_text)));
    }
    let column = c.right.as_ref().and_then(own)?;
    let mirror = match c.op.as_str() {
        "=" => "=",
        "<>" => "<>",
        "<" => ">",
        ">" => "<",
        "<=" => ">=",
        ">=" => "<=",
        _ => return None,
    };
    Some((column, mirror.to_string(), Some((c.left, c.left_text))))
}

/// The indexes whose every entry a scan's rows come from: an index scan's own, and a bitmap
/// scan's where it reads one, or the intersection of several (`BitmapAnd`). A union of several
/// (`BitmapOr`) gives rows each of only one, so none of their predicates holds of them all.
fn indexes_read(node: &Value) -> Vec<&str> {
    fn bitmap<'p>(node: &'p Value, out: &mut Vec<&'p str>) {
        match node["Node Type"].as_str() {
            Some("Bitmap Index Scan") => out.extend(node["Index Name"].as_str()),
            Some("BitmapAnd") => node["Plans"].as_array().into_iter().flatten().for_each(|child| bitmap(child, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    match node["Node Type"].as_str() {
        Some("Index Scan" | "Index Only Scan") => out.extend(node["Index Name"].as_str()),
        Some("Bitmap Heap Scan") => node["Plans"].as_array().into_iter().flatten().for_each(|child| bitmap(child, &mut out)),
        _ => {}
    }
    out
}

/// The conjuncts of a condition as Postgres writes it: the parts of its outermost `AND`, each
/// without the parentheses around it, read past string literals and quoted names.
fn conjuncts(text: &str) -> Vec<String> {
    let text = unwrapped_text(text.trim());
    let mut out = Vec::new();
    let (mut depth, mut quote, mut start) = (0i32, None::<char>, 0usize);
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ' ') if depth == 0 && text[i..].starts_with(" AND ") => {
                out.push(unwrapped_text(text[start..i].trim()).to_string());
                start = i + " AND ".len();
            }
            _ => {}
        }
    }
    out.push(unwrapped_text(text[start..].trim()).to_string());
    out
}

/// A condition without the parentheses around the whole of it, as many pairs as there are.
fn unwrapped_text(mut text: &str) -> &str {
    while let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        // The first parenthesis must close at the last, outside strings and quoted names.
        let (mut depth, mut quote, mut whole) = (1i32, None::<char>, true);
        for c in inner.chars() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, '(') => depth += 1,
                (None, ')') => {
                    depth -= 1;
                    if depth == 0 {
                        whole = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if !whole || depth != 1 {
            break;
        }
        text = inner.trim();
    }
    text
}

/// An equality whose right side is a column of the read's own table, written bare, and whose left
/// is not, written the other way round: `:org_id = org_id` is `org_id = :org_id`, as the plan
/// writes it where an index serves it, so one condition reads one way however the statement wrote
/// it.
fn column_first(condition: &str) -> String {
    let bare = |side: &str| {
        let side = side.trim();
        (side.starts_with('"') && side.ends_with('"') && side.len() > 1 && !side[1..side.len() - 1].contains('"'))
            || (!side.is_empty() && side.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !side.starts_with(|c: char| c.is_ascii_digit()))
    };
    let (mut depth, mut quote, mut at) = (0i32, None::<char>, None);
    for (i, c) in condition.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            (None, ' ') if depth == 0 && condition[i..].starts_with(" = ") => {
                if at.is_some() {
                    return condition.to_string();
                }
                at = Some(i);
            }
            _ => {}
        }
    }
    match at.map(|i| (&condition[..i], &condition[i + 3..])) {
        Some((left, right)) if bare(right) && !bare(left) => format!("{right} = {left}"),
        _ => condition.to_string(),
    }
}

/// A condition with each column of the table named `alias` written bare: `invoices.org_id = $1`
/// is `org_id = $1`. Another table's columns keep their alias.
fn unqualified(condition: &str, alias: &str) -> String {
    let quoted = format!("\"{}\".", alias.replace('"', "\"\""));
    let bare = format!("{alias}.");
    let plain = alias.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    let mut out = String::with_capacity(condition.len());
    let mut quote = None::<char>;
    let mut prev = None::<char>;
    let mut rest = condition;
    while let Some(c) = rest.chars().next() {
        // A placeholder's name (`:i.org_id`) or a cast's type (`::i.t`) holds no column.
        let at_word = quote.is_none() && !prev.is_some_and(|p| p.is_alphanumeric() || matches!(p, '_' | '"' | '.' | '$' | ':'));
        if at_word {
            if let Some(after) = rest.strip_prefix(quoted.as_str()).or_else(|| if plain { rest.strip_prefix(bare.as_str()) } else { None }) {
                rest = after;
                prev = None;
                continue;
            }
        }
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '\'' | '"') => quote = Some(c),
            _ => {}
        }
        out.push(c);
        prev = Some(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}


#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn named(names: &[&str]) -> HashMap<String, String> {
        names.iter().enumerate().map(|(i, n)| (format!("${}", i + 1), format!(":{n}"))).collect()
    }

    /// The analysis of a statement that touches these tables.
    fn analyzed(sql: &str, tables: &[&str]) -> Analysis {
        let mut analysis = reylo_engine_core::analysis::bare_of(sql, reylo_engine_core::dialect::Dialect::Postgres, Vec::new());
        analysis.rewritten.sql = sql.to_string();
        let capabilities = analysis.capabilities.insert(Default::default());
        tables.iter().for_each(|table| capabilities.touch(table.to_string(), reylo_engine_core::types::Access::Read));
        analysis
    }

    fn reads(plan: Value, names: &[&str], catalog: &PgCatalog) -> Vec<(String, Vec<String>)> {
        postgres(&json!([{ "Plan": plan }]), &analyzed("select", &[]), &named(names), catalog).unwrap_or_default().into_iter().map(|r| (r.table, r.conditions.into_iter().map(|c| c.sql).collect())).collect()
    }

    fn read(table: &str, conditions: &[&str]) -> (String, Vec<String>) {
        (table.to_string(), conditions.iter().map(|c| c.to_string()).collect())
    }

    fn scan(alias: &str, filter: &str) -> Value {
        json!({"Node Type": "Seq Scan", "Relation Name": "invoices", "Schema": "public", "Alias": alias, "Filter": filter})
    }

    #[test]
    fn each_read_has_the_conjuncts_of_its_conditions() {
        let none = PgCatalog::default();
        assert_eq!(reads(scan("invoices", "((invoices.deleted_at IS NULL) AND (invoices.org_id = $1))"), &["org_id"], &none), [read("public.invoices", &["deleted_at IS NULL", "org_id = :org_id"])]);
        // An OR is one condition, as an optional filter is.
        assert_eq!(reads(scan("invoices", "(($1 IS NULL) OR (invoices.org_id = $1))"), &["org_id"], &none), [read("public.invoices", &["(:org_id IS NULL) OR (org_id = :org_id)"])]);
        // Another table's column keeps its alias.
        let join = json!({"Node Type": "Nested Loop", "Plans": [
            {"Node Type": "Index Only Scan", "Index Name": "orgs_pkey", "Relation Name": "orgs", "Schema": "public", "Alias": "o", "Index Cond": "(o.id = $1)"},
            {"Node Type": "Index Scan", "Index Name": "invoices_pkey", "Relation Name": "invoices", "Schema": "public", "Alias": "i", "Index Cond": "(i.id = o.id)", "Filter": "(i.org_id = $1)"}
        ]});
        assert_eq!(reads(join, &["org_id"], &none), [read("public.orgs", &["id = :org_id"]), read("public.invoices", &["id = o.id", "org_id = :org_id"])]);
        // A string or a quoted name holding a parenthesis or ` AND ` splits nothing.
        assert_eq!(reads(scan("My Notes", "((\"My Notes\".body = 'a AND (b'::text) AND (\"My Notes\".\"x AND y\" = $1))"), &["x"], &none), [read("public.invoices", &["body = 'a AND (b'::text", "\"x AND y\" = :x"])]);
        // A table's name is written as `capabilities.tables` writes it.
        assert_eq!(reads(json!({"Node Type": "Seq Scan", "Relation Name": "a.b", "Schema": "public", "Alias": "a.b"}), &[], &none), [read("public.\"a.b\"", &[])]);
        // A statement that reads no table has no read.
        assert_eq!(reads(json!({"Node Type": "Result"}), &[], &none), []);
    }

    #[test]
    fn a_condition_on_the_tables_own_column_says_its_column_operator_and_operand() {
        let plan = json!([{"Plan": scan("i", "(($1 = i.org_id) AND (i.deleted_at IS NULL) AND ((i.status)::text = 'paid'::text) AND (i.expires_at > now()) AND (o.id = i.org_id) AND ((i.created_at)::date = $1) AND (i.\"otherId\" = o.\"Id\") AND (i.org_id = $3) AND (i.cents = $2) AND ((i.org_id = $1) OR (i.cents = 0)))")}]);
        let mut names = named(&["org_id"]);
        names.insert("$2".into(), "$2".into());
        names.insert("$3".into(), ":i.org_id".into());
        let conditions: Vec<Value> = postgres(&plan, &analyzed("select", &[]), &names, &PgCatalog::default()).unwrap_or_default().remove(0).conditions.iter().map(|c| serde_json::to_value(c).unwrap()).collect();
        assert_eq!(conditions, [
            json!({"sql": "org_id = :org_id", "column": "org_id", "op": "=", "param": "org_id"}),
            json!({"sql": "deleted_at IS NULL", "column": "deleted_at", "op": "IS NULL"}),
            json!({"sql": "(status)::text = 'paid'::text"}),
            json!({"sql": "expires_at > now()", "column": "expires_at", "op": ">", "value": "now()"}),
            json!({"sql": "org_id = o.id", "column": "org_id", "op": "=", "value": "o.id"}),
            json!({"sql": "(created_at)::date = :org_id"}),
            json!({"sql": "\"otherId\" = o.\"Id\"", "column": "otherId", "op": "=", "value": "o.\"Id\""}),
            json!({"sql": "org_id = :i.org_id", "column": "org_id", "op": "=", "param": "i.org_id"}),
            json!({"sql": "cents = $2", "column": "cents", "op": "=", "param": "2"}),
            json!({"sql": "(org_id = :org_id) OR (cents = 0)"}),
        ]);
    }

    #[test]
    fn a_subquerys_result_is_never_taken_for_a_parameter() {
        // Postgres 14 to 16: `where id = (select max(id) …) and org_id = :org_id and deleted_at is null`,
        // whose subquery's result is written `$1`, as the parameter is.
        let mut plan = scan("invoices", "((invoices.deleted_at IS NULL) AND (invoices.org_id = $1) AND (invoices.cents = $2))");
        plan["Plans"] = json!([{"Node Type": "Result", "Subplan Name": "InitPlan 2 (returns $1)", "Plans": [{"Node Type": "Result", "Subplan Name": "InitPlan 1 (returns $0)"}]}]);
        assert_eq!(reads(plan, &["org_id", "cents"], &PgCatalog::default()), [read("public.invoices", &["deleted_at IS NULL", "cents = :cents"])]);
    }

    #[test]
    fn a_written_table_is_read_by_the_scan_beneath_or_by_a_conflict() {
        let none = PgCatalog::default();
        let write = |operation: &str, plans: Value| json!({"Node Type": "ModifyTable", "Operation": operation, "Relation Name": "invoices", "Schema": "public", "Alias": "invoices", "Plans": plans});
        assert_eq!(reads(write("Update", json!([scan("invoices", "(invoices.id = $1)")])), &["id"], &none), [read("public.invoices", &["id = :id"])]);
        // An INSERT reads nothing of its table, unless a conflict has it change the row it finds.
        let insert = |resolution: Option<&str>, filter: Option<&str>| {
            let mut plan = write("Insert", json!([{"Node Type": "Result"}]));
            if let Some(resolution) = resolution { plan["Conflict Resolution"] = json!(resolution); }
            if let Some(filter) = filter { plan["Conflict Filter"] = json!(filter); }
            plan
        };
        assert_eq!(reads(insert(None, None), &[], &none), []);
        assert_eq!(reads(insert(Some("NOTHING"), None), &[], &none), []);
        assert_eq!(reads(insert(Some("UPDATE"), None), &[], &none), [read("public.invoices", &[])]);
        assert_eq!(reads(insert(Some("UPDATE"), Some("(invoices.org_id = $1)")), &["org_id"], &none), [read("public.invoices", &["org_id = :org_id"])]);
    }

    #[test]
    fn a_partial_index_a_read_relies_on_lends_its_predicate() {
        let mut catalog = PgCatalog::default();
        catalog.predicates.insert(("public".into(), "invoices_live".into()), "(deleted_at IS NULL)".into());
        catalog.predicates.insert(("public".into(), "invoices_open".into()), "(paid_at IS NULL)".into());
        let index = |name: &str| json!({"Node Type": "Bitmap Index Scan", "Index Name": name, "Index Cond": "(invoices.org_id = $1)"});
        let scan = json!({"Node Type": "Index Scan", "Index Name": "invoices_live", "Relation Name": "invoices", "Schema": "public", "Alias": "invoices", "Index Cond": "(invoices.org_id = $1)"});
        assert_eq!(reads(scan, &["org_id"], &catalog), [read("public.invoices", &["org_id = :org_id", "deleted_at IS NULL"])]);
        let heap = |child: Value| json!({"Node Type": "Bitmap Heap Scan", "Relation Name": "invoices", "Schema": "public", "Alias": "invoices", "Recheck Cond": "(invoices.org_id = $1)", "Plans": [child]});
        // Rows from two indexes at once meet both predicates; rows from either, neither.
        let both = heap(json!({"Node Type": "BitmapAnd", "Plans": [index("invoices_live"), index("invoices_open")]}));
        assert_eq!(reads(both, &["org_id"], &catalog), [read("public.invoices", &["org_id = :org_id", "deleted_at IS NULL", "paid_at IS NULL"])]);
        let either = heap(json!({"Node Type": "BitmapOr", "Plans": [index("invoices_live"), index("invoices_open")]}));
        assert_eq!(reads(either, &["org_id"], &catalog), [read("public.invoices", &["org_id = :org_id"])]);
    }

    #[test]
    fn a_unions_value_is_never_taken_for_its_first_querys() {
        // `org_id in (select :org_id union all select parent_id from orgs where id = :org_id)`, whose
        // plan writes the value of either query as the first one's.
        let catalog = PgCatalog::default();
        let orgs = |relationship: &str| json!({"Node Type": "Seq Scan", "Parent Relationship": relationship, "Relation Name": "orgs", "Schema": "public", "Alias": "orgs", "Output": ["orgs.parent_id"], "Filter": "(orgs.id = $1)"});
        let result = || json!({"Node Type": "Result", "Parent Relationship": "Member", "Output": ["$1"]});
        let looked_up = |by: &str| json!({"Node Type": "Index Scan", "Parent Relationship": "Inner", "Index Name": "invoices_org", "Relation Name": "invoices", "Schema": "public", "Alias": "invoices", "Index Cond": format!("(invoices.org_id = {by})"), "Filter": "((invoices.deleted_at IS NULL) AND (invoices.kind = ANY ($2)) AND (invoices.id = $1))"});
        let union = |node: &str, arms: [Value; 2], by: &str| reads(json!({"Node Type": "Nested Loop", "Join Type": "Inner", "Plans": [{"Node Type": "Unique", "Parent Relationship": "Outer", "Plans": [{"Node Type": node, "Parent Relationship": "Outer", "Plans": arms}]}, looked_up(by)]}), &["org_id", "kinds"], &catalog);
        // What the statement itself asks beside the union stays.
        let kept = [read("public.orgs", &["id = :org_id"]), read("public.invoices", &["deleted_at IS NULL", "kind = ANY (:kinds)", "id = :org_id"])];
        for node in ["Append", "Merge Append", "SetOp"] {
            assert_eq!(union(node, [result(), orgs("Member")], "($1)"), kept, "{node}");
            assert_eq!(union(node, [orgs("Member"), result()], "orgs.parent_id"), kept, "{node}");
        }
        // Two queries of one table, each giving another column of it, are no partitions.
        let mut cents = orgs("Member");
        (cents["Alias"], cents["Output"], cents["Filter"]) = (json!("orgs_1"), json!(["orgs_1.id"]), json!("(orgs_1.id = $1)"));
        assert_eq!(union("Append", [orgs("Member"), cents], "orgs.parent_id"), kept);
        // A condition that is no comparison.
        let other = |condition: &str| union("Append", [result(), orgs("Member")], &format!("$1) AND {condition} AND (invoices.cents = 1")).remove(1).1;
        assert!(!other("((invoices.cents = 0) OR (invoices.org_id = ($1)))").iter().any(|sql| sql.contains("OR")));
        assert!(other("((invoices.cents = 0) OR (invoices.org_id = $1))").iter().any(|sql| sql.contains("OR")));
        // Within one of its queries each name is that query's own, and with no union the value a
        // subquery computes is its one.
        let inner = json!({"Node Type": "Nested Loop", "Join Type": "Inner", "Parent Relationship": "Member", "Plans": [orgs("Outer"), looked_up("orgs.id")]});
        assert!(reads(json!({"Node Type": "Append", "Plans": [inner, result()]}), &["org_id", "kinds"], &catalog)[1].1.contains(&"org_id = orgs.id".to_string()));
        let alone = reads(json!({"Node Type": "Nested Loop", "Join Type": "Inner", "Plans": [{"Node Type": "Result", "Parent Relationship": "Outer"}, looked_up("($1)")]}), &["org_id", "kinds"], &catalog);
        assert!(alone[0].1.contains(&"org_id = (:org_id)".to_string()), "{alone:?}");
    }

    #[test]
    fn a_value_another_node_computed_stands_in_parentheses_of_its_own() {
        // As Postgres 14 and 18 write each.
        for condition in ["i.org_id = ($1)", "i.name = (lower($1))", "i.org_id = (CASE WHEN ($1 > 1) THEN 1 ELSE 2 END)", "('2020-01-01 00:00:00-08'::timestamp with time zone) = i.at", "i.org_id = ((($1 + 1)) + 1)", "(i.id = (5)) OR (i.name = 'x'::text)", "i.org_id = (($1 + 1))", "i.id = ANY (($1))", "i.id = ANY (ARRAY[($1), 7])", "($1) OR (i.name = 'x'::text)", "i.org_id = (($1))::bigint", "lower(($1)) = i.name"] {
            assert!(computed(condition), "{condition}");
        }
        for condition in ["i.org_id = $1", "i.org_id = ($1)::bigint", "i.id = ($1 + 1)", "(i.status)::text = 'a (b)'::text", "i.id = ANY ($1)", "i.id = ANY ('{1,2}'::integer[])", "lower(i.name) = lower($1)", "(i.a IS NULL) OR (i.b = $1)", "NOT (hashed SubPlan 1)", "i.org_id = (SubPlan 1)", "i.org_id = (InitPlan 1).col1", "(i.name COLLATE \"C\") = 'x'::text", "i.created_at > (now() - '7 days'::interval)"] {
            assert!(!computed(condition), "{condition}");
        }
    }

    #[test]
    fn a_subquery_a_unions_queries_share_says_nothing_of_what_the_first_gives_it() {
        // `select (select count(*) from invoices i where i.org_id = o.org) from (select :org_id as org
        // union all select parent_id from orgs) o`: Postgres writes the subquery once.
        let counted = |condition: &str| json!({"Node Type": "Aggregate", "Parent Relationship": "SubPlan", "Subplan Name": "SubPlan 1", "Plans": [{"Node Type": "Seq Scan", "Parent Relationship": "Outer", "Relation Name": "invoices", "Schema": "public", "Alias": "i", "Filter": condition}]});
        let first = |condition: &str| json!({"Node Type": "Result", "Parent Relationship": "Member", "Output": ["$1", "(SubPlan 1)"], "Plans": [counted(condition)]});
        let second = |runs: &str| json!({"Node Type": "Seq Scan", "Parent Relationship": "Member", "Relation Name": "orgs", "Schema": "public", "Alias": "orgs", "Output": ["orgs.parent_id", runs]});
        let union = |condition: &str, runs: &str| reads(json!({"Node Type": "Append", "Plans": [first(condition), second(runs)]}), &["org_id"], &PgCatalog::default()).remove(0);
        let condition = "((i.org_id = $1) AND (i.deleted_at IS NULL) AND (i.kind = 'paid'::text))";
        assert_eq!(union(condition, "(SubPlan 1)"), read("public.invoices", &["deleted_at IS NULL", "kind = 'paid'::text"]));
        // One of the first query's own, and one that is run once and given nothing.
        for runs in ["orgs.id", "(hashed SubPlan 1)", "(SubPlan 11)"] {
            assert_eq!(union(condition, runs), read("public.invoices", &["org_id = :org_id", "deleted_at IS NULL", "kind = 'paid'::text"]), "{runs}");
        }
    }

    #[test]
    fn an_append_of_partitions_is_their_tables_own_where_the_statement_unites_nothing() {
        // `select count(*) from ev where (select count(*) from invoices i where i.org_id = ev.org_id
        // and i.kind = :kind) > 0`. A union of `ev_1` and `ev_2` has the same plan, though it may give
        // the subquery another column of each.
        let mut catalog = PgCatalog::default();
        for n in 1..=2 {
            catalog.roots.insert(("public".into(), format!("ev_{n}")), ("public".into(), "ev".into()));
        }
        let part = |alias: &str| json!({"Node Type": "Seq Scan", "Parent Relationship": "Member", "Relation Name": alias, "Schema": "public", "Alias": alias, "Filter": "((SubPlan 1) > 0)"});
        let mut first = part("ev_1");
        first["Plans"] = json!([{"Node Type": "Aggregate", "Parent Relationship": "SubPlan", "Subplan Name": "SubPlan 1", "Plans": [{"Node Type": "Seq Scan", "Parent Relationship": "Outer", "Relation Name": "invoices", "Schema": "public", "Alias": "i", "Filter": "((i.kind = $1) AND (i.org_id = ev_1.org_id))"}]}]);
        let plan = json!([{ "Plan": {"Node Type": "Append", "Plans": [first, part("ev_2")]} }]);
        let conditions = |sql: &str, tables: &[&str]| {
            let reads = postgres(&plan, &analyzed(sql, tables), &named(&["kind"]), &catalog).unwrap();
            reads.into_iter().find(|read| read.table == "public.invoices").unwrap().conditions.into_iter().map(|c| c.sql).collect::<Vec<_>>()
        };
        // One partition is planned away, which the statement doesn't name.
        let tables = ["public.ev", "public.ev_1", "public.ev_2", "public.ev_3", "public.invoices"];
        let counted = |from: &str| format!("select count(*) from {from} e where (select count(*) from invoices i where i.org_id = e.org_id and i.kind = $1) > 0 /* no union */");
        assert_eq!(conditions(&counted("ev"), &tables), ["kind = :kind", "org_id = ev_1.org_id"]);
        assert!(conditions(&counted("(select org_id from ev_1 UNION ALL select id from ev_2)"), &tables).is_empty());
        // A view may hold the union.
        for (view, from) in [("app.ev", "ev"), ("public.recent", "Recent"), ("public.recent", "U&\"r\\0065cent\""), ("app.\"Recent \"\"ones\"", "app.\"Recent \"\"ones\"")] {
            assert!(conditions(&counted(from), &[&tables[..], &[view]].concat()).is_empty(), "{from}");
        }
    }

    #[test]
    fn a_partition_is_read_as_its_partitioned_table_once() {
        let mut catalog = PgCatalog::default();
        for n in 1..=2 {
            catalog.roots.insert(("public".into(), format!("ev_p{n}")), ("public".into(), "ev".into()));
        }
        let part = |n: u32, alias: &str| json!({"Node Type": "Seq Scan", "Relation Name": format!("ev_p{n}"), "Schema": "public", "Alias": alias, "Filter": format!("({alias}.kind = $1)")});
        assert_eq!(reads(json!({"Node Type": "Append", "Plans": [part(1, "ev_1"), part(2, "ev_2")]}), &["kind"], &catalog), [read("public.ev", &["kind = :kind"])]);
        // A partition the statement names itself, whatever its alias, holds its table's rows.
        assert_eq!(reads(part(2, "ev_p2"), &["kind"], &catalog), [read("public.ev", &["kind = :kind"])]);
        assert_eq!(reads(part(1, "ev_1"), &["kind"], &catalog), [read("public.ev", &["kind = :kind"])]);
        // A table of the same name in another schema is its own.
        catalog.roots.insert(("tenant_1".into(), "ev".into()), ("public".into(), "ev".into()));
        let other = json!({"Node Type": "Seq Scan", "Relation Name": "ev", "Schema": "tenant_1", "Alias": "ev", "Filter": "(ev.kind = $1)"});
        assert_eq!(reads(other, &["kind"], &catalog), [read("public.ev", &["kind = :kind"])]);
    }

    #[test]
    fn a_node_that_reads_tables_it_doesnt_name_leaves_no_word_on_the_reads() {
        let catalog = PgCatalog::default();
        let count = |node: Value| postgres(&json!([{ "Plan": node }]), &analyzed("select", &[]), &named(&[]), &catalog).map(|reads| reads.len());
        assert_eq!(count(json!({"Node Type": "Custom Scan", "Custom Plan Provider": "ChunkAppend"})), None);
        assert_eq!(count(json!({"Node Type": "Foreign Scan", "Relations": "(a) INNER JOIN (b)"})), None);
        assert_eq!(count(json!({"Node Type": "Hash Join", "Plans": [scan("i", "(i.id = $1)"), {"Node Type": "Custom Scan"}]})), None);
        assert_eq!(count(json!({"Node Type": "Foreign Scan", "Relation Name": "remote", "Schema": "public", "Alias": "remote"})), Some(1));
    }
}
