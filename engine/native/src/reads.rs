//! The reads a Postgres plan makes of each table, and the conditions every row of each read meets
//! (`capabilities.reads`), as Postgres's own plan of the statement states them: it attaches each
//! condition on one table to the scan of it, through a join's equalities, a subquery it pulled up
//! and a view it expanded.
//!
//! The missing-index lint ([`crate::scans`]) reads the same plan for advice, where a plan it can't
//! read costs a warning. A read here is a claim another check may rest on, so what the plan leaves
//! in doubt is left out: a listed condition holds of every row of its read, and one that isn't
//! listed may hold all the same.

use crate::scans::{written, PgCatalog};
use reylo_engine_core::types::{Condition, TableRead};
use reylo_engine_postgres::conditions::{comparison, Side};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Each read of a table in a Postgres plan, the same read twice (a partition each, under their
/// partitioned table) as one. A row an INSERT's `on conflict do update` changes is read by no
/// scan, only through the conflict, so it is a read too, under the conflict's own condition. None
/// where a node reads tables it doesn't name: an extension's custom scan (Citus, TimescaleDB) or
/// a foreign join or aggregate a foreign data wrapper sends to its server, whose reads are not here.
pub fn postgres(plan: &Value, placeholders: &HashMap<String, String>, catalog: &PgCatalog) -> Option<Vec<TableRead>> {
    let root = plan.get(0).and_then(|p| p.get("Plan")).unwrap_or(plan);
    if unnamed(root) {
        return None;
    }
    let mut computed = HashSet::new();
    subquery_results(root, &mut computed);
    let mut out = Vec::new();
    walk(root, &Context { placeholders, catalog, computed }, &mut out);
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
                if parameters(&conjunct).any(|n| context.computed.contains(n)) {
                    continue;
                }
                let condition = condition(&conjunct, alias, context.placeholders);
                if !conditions.contains(&condition) {
                    conditions.push(condition);
                }
            }
            // A partition is read as its partitioned table, whose rows it holds, even where the
            // statement names the partition itself.
            let own = key(relation);
            let (schema, relation) = context.catalog.roots.get(&own).filter(|root| **root != own).map_or((schema, relation), |(s, r)| (s.as_str(), r.as_str()));
            let read = TableRead { table: format!("{}.{}", identifier(schema), identifier(relation)), conditions };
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

    fn reads(plan: Value, names: &[&str], catalog: &PgCatalog) -> Vec<(String, Vec<String>)> {
        postgres(&json!([{ "Plan": plan }]), &named(names), catalog).unwrap_or_default().into_iter().map(|r| (r.table, r.conditions.into_iter().map(|c| c.sql).collect())).collect()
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
        let conditions: Vec<Value> = postgres(&plan, &names, &PgCatalog::default()).unwrap_or_default().remove(0).conditions.iter().map(|c| serde_json::to_value(c).unwrap()).collect();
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
        let count = |node: Value| postgres(&json!([{ "Plan": node }]), &named(&[]), &catalog).map(|reads| reads.len());
        assert_eq!(count(json!({"Node Type": "Custom Scan", "Custom Plan Provider": "ChunkAppend"})), None);
        assert_eq!(count(json!({"Node Type": "Foreign Scan", "Relations": "(a) INNER JOIN (b)"})), None);
        assert_eq!(count(json!({"Node Type": "Hash Join", "Plans": [scan("i", "(i.id = $1)"), {"Node Type": "Custom Scan"}]})), None);
        assert_eq!(count(json!({"Node Type": "Foreign Scan", "Relation Name": "remote", "Schema": "public", "Alias": "remote"})), Some(1));
    }
}
