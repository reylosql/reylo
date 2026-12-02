//! The tables a statement reads every row of where an index could narrow the read: the database's
//! own plan of the statement, read for a table it scans whole to filter, or to join to rows another
//! table narrows. Nothing here runs the statement, and the plan needs no rows in the tables, so it
//! reads the same on an empty development database as on a full one.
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
    /// The table, as the plan names it.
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

/// Adds each scan to the analysis's notes, which the type check shows in the query's hover and
/// which fail nothing: the type check has no level below an error. A statement with a diagnostic
/// is left as it is.
pub fn note(analysis: &mut reylo_engine_core::api::Analysis, scans: &[Scan], database: &str) {
    if !analysis.diagnostics.is_empty() {
        return;
    }
    for scan in scans {
        let note = format!("{}.", scan.message(database));
        if !analysis.notes.contains(&note) {
            analysis.notes.push(note);
        }
    }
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

/// The scans of a Postgres plan, `explain (format json)`'s answer, planned with sequential scans
/// off and for any values of the parameters (a generic plan), so that a sequential scan, or an index
/// read from end to end, is one no index could narrow. `placeholders` maps each `$n` of the plan to
/// the placeholder the statement wrote. A table is reported when the plan reads all of it and
/// filters what it reads, or reads all of it to join it to rows another side of the join narrows;
/// read whole with nothing to narrow it by (`select … from calls`), it is the statement's own ask.
pub fn postgres(plan: &Value, placeholders: &HashMap<String, String>) -> Vec<Scan> {
    let mut out = Vec::new();
    let root = plan.get(0).and_then(|p| p.get("Plan")).unwrap_or(plan);
    postgres_node(root, placeholders, &mut out);
    distinct(out)
}

fn postgres_node(node: &Value, placeholders: &HashMap<String, String>, out: &mut Vec<Scan>) {
    let children = node["Plans"].as_array().map(Vec::as_slice).unwrap_or_default();
    if let (Some(table), Some(filter)) = (whole_table(node), node["Filter"].as_str()) {
        out.push(postgres_scan(node, table, false, filter, placeholders));
    }
    let kind = node["Node Type"].as_str().unwrap_or_default();
    if (kind.ends_with("Join") || kind == "Nested Loop") && children.len() == 2 {
        if let Some(condition) = ["Hash Cond", "Merge Cond", "Join Filter"].iter().find_map(|k| node[*k].as_str()) {
            for (side, other) in [(&children[0], &children[1]), (&children[1], &children[0])] {
                if let Some(scan) = beneath(side).filter(|s| s["Filter"].is_null()) {
                    if narrowed(other) {
                        let table = whole_table(scan).unwrap_or_default();
                        out.push(postgres_scan(scan, table, true, condition, placeholders));
                    }
                }
            }
        }
    }
    for child in children {
        postgres_node(child, placeholders, out);
    }
}

fn postgres_scan(node: &Value, table: &str, join: bool, condition: &str, placeholders: &HashMap<String, String>) -> Scan {
    let alias = node["Alias"].as_str().filter(|a| *a != table).map(String::from);
    Scan { table: table.to_string(), alias, join, condition: Some(written(condition, placeholders)), columns: Vec::new() }
}

/// The table a scan node reads every row of: a sequential scan, an index scan with no index
/// condition, or a bitmap scan built from one.
fn whole_table(node: &Value) -> Option<&str> {
    let table = node["Relation Name"].as_str()?;
    let whole = match node["Node Type"].as_str()? {
        "Seq Scan" => true,
        "Index Scan" | "Index Only Scan" => node["Index Cond"].is_null(),
        "Bitmap Heap Scan" => unconditioned_bitmap(node),
        _ => false,
    };
    whole.then_some(table)
}

/// Whether a bitmap scan reads an index whole: some bitmap index scan under it has no condition.
fn unconditioned_bitmap(node: &Value) -> bool {
    node["Plans"].as_array().is_some_and(|plans| plans.iter().any(|p| if p["Node Type"] == "Bitmap Index Scan" { p["Index Cond"].is_null() } else { unconditioned_bitmap(p) }))
}

/// The scan that reads a join's side whole, through nodes that only pass its rows on (a hash, a
/// sort, a materialization), never through another join.
fn beneath(node: &Value) -> Option<&Value> {
    if whole_table(node).is_some() {
        return Some(node);
    }
    let kind = node["Node Type"].as_str()?;
    let children = node["Plans"].as_array()?;
    if node["Relation Name"].is_null() && children.len() == 1 && !kind.ends_with("Join") && kind != "Nested Loop" {
        beneath(&children[0])
    } else {
        None
    }
}

/// Whether a side of a join reads only some of its rows: an index condition or a filter anywhere in it.
fn narrowed(node: &Value) -> bool {
    ["Index Cond", "Recheck Cond", "Filter", "Hash Cond", "Merge Cond", "Join Filter"].iter().any(|k| !node[*k].is_null()) || node["Plans"].as_array().is_some_and(|plans| plans.iter().any(narrowed))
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

/// A condition as the plan writes it, its outer parentheses dropped and each `$n` written as the
/// statement wrote its placeholder.
fn written(condition: &str, placeholders: &HashMap<String, String>) -> String {
    let condition = condition.strip_prefix('(').and_then(|c| c.strip_suffix(')')).filter(|inner| balanced(inner)).unwrap_or(condition);
    let mut out = String::with_capacity(condition.len());
    let mut chars = condition.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '$' && chars.peek().is_some_and(|(_, d)| d.is_ascii_digit()) {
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

/// One instruction of a SQLite program, as `explain` lists it.
#[derive(Clone, Debug)]
pub struct Op {
    pub addr: i64,
    pub opcode: String,
    pub p1: i64,
    pub p2: i64,
    pub p3: i64,
}

/// What a cursor of a SQLite program reads: a table, or an index of one, and its columns in order.
#[derive(Clone, Debug)]
pub struct Btree {
    pub table: String,
    pub columns: Vec<String>,
}

/// The instructions that end a row's test by skipping it: a comparison, a truth test, or a lookup
/// that finds nothing.
const TESTS: [&str; 14] = ["Eq", "Ne", "Lt", "Le", "Gt", "Ge", "If", "IfNot", "IsNull", "NotNull", "IsTrue", "IsType", "Found", "NotFound"];

/// The scans of a SQLite program, `explain`'s answer. SQLite's `explain query plan` writes `SCAN
/// calls` for a table it reads whole whether it filters the rows or not, so the program is read
/// instead: a loop that starts at a table's (or an index's) first row and goes to its next, and
/// that skips a row on a test, reads the table whole to filter it. A test that reads another
/// table's column is a join. `btree` names what a cursor opens, by its database and root page.
/// A table SQLite builds an automatic index of, for a join, is a join no index serves.
pub fn sqlite(ops: &[Op], btree: impl Fn(i64, i64) -> Option<Btree>) -> Vec<Scan> {
    let mut opened: HashMap<i64, Btree> = HashMap::new();
    for op in ops.iter().filter(|o| o.opcode == "OpenRead") {
        if let Some(b) = btree(op.p3, op.p2) {
            opened.insert(op.p1, b);
        }
    }
    let autoindexes: Vec<i64> = ops.iter().filter(|o| o.opcode == "OpenAutoindex").map(|o| o.p1).collect();
    let mut out = Vec::new();
    for start in ops.iter().filter(|o| o.opcode == "Rewind" || o.opcode == "Last") {
        let Some(read) = opened.get(&start.p1) else { continue };
        let Some(next) = ops.iter().find(|o| o.addr > start.addr && (o.opcode == "Next" || o.opcode == "Prev") && o.p1 == start.p1) else { continue };
        let body: Vec<&Op> = ops.iter().filter(|o| o.addr > start.addr && o.addr < next.addr).collect();
        // A column of a table the program opened, and the table it is of.
        let column_of = |o: &Op| -> Option<(&Btree, Option<String>)> {
            if o.opcode != "Column" {
                return None;
            }
            let b = opened.get(&o.p1)?;
            Some((b, b.columns.get(usize::try_from(o.p2).ok()?).cloned()))
        };
        if body.iter().any(|o| o.opcode == "IdxInsert" && autoindexes.contains(&o.p1)) {
            let columns: Vec<String> = body.iter().filter(|o| o.p1 == start.p1).filter_map(|o| column_of(o).and_then(|(_, c)| c)).collect();
            out.push(Scan { table: read.table.clone(), alias: None, join: true, condition: None, columns: unique(columns) });
            continue;
        }
        let Some(last) = body.iter().filter(|o| TESTS.contains(&o.opcode.as_str()) && o.p2 == next.addr).map(|o| o.addr).max() else { continue };
        // The loops nested inside this one, whose reads are their own.
        let mut nested: Vec<(i64, i64)> = Vec::new();
        for s in body.iter().filter(|o| (o.opcode == "Rewind" || o.opcode == "Last") && o.p1 != start.p1) {
            if let Some(n) = ops.iter().find(|o| o.addr > s.addr && (o.opcode == "Next" || o.opcode == "Prev") && o.p1 == s.p1) {
                nested.push((s.addr, n.addr));
            }
        }
        // The columns read up to the last test. A read of the same table through another cursor
        // (its row, behind an index read whole) is the table's own column; one of another table's
        // makes the test a join.
        let (mut columns, mut join) = (Vec::new(), false);
        for o in body.iter().filter(|o| o.addr < last && !nested.iter().any(|&(a, b)| o.addr > a && o.addr < b)) {
            let Some((b, name)) = column_of(o) else { continue };
            if b.table == read.table {
                columns.extend(name);
            } else {
                join = true;
            }
        }
        out.push(Scan { table: read.table.clone(), alias: None, join, condition: None, columns: unique(columns) });
    }
    distinct(out)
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

/// The scans of a MySQL plan, `explain format=json`'s answer. MySQL plans with the parameters'
/// values, and reads every row of a table by `"access_type": "ALL"`, or `"index"` for an index read
/// end to end, with its condition in `attached_condition`. On a table with few rows it may read
/// all of it even where an index serves the condition, so a table is reported only where no index
/// MySQL could use for it (`possible_keys`) starts with a column the condition reads.
/// `tables` maps each name the plan gives a table to the table, and `leading` each table's indexes
/// to their first column.
pub fn mysql(plan: &Value, tables: &HashMap<String, String>, leading: &HashMap<String, HashMap<String, String>>) -> Vec<Scan> {
    let mut out = Vec::new();
    mysql_node(plan, tables, leading, &mut out);
    distinct(out)
}

fn mysql_node(node: &Value, tables: &HashMap<String, String>, leading: &HashMap<String, HashMap<String, String>>, out: &mut Vec<Scan>) {
    match node {
        Value::Array(items) => items.iter().for_each(|v| mysql_node(v, tables, leading, out)),
        Value::Object(fields) => {
            if let (Some(name), Some(access), Some(condition)) = (node["table_name"].as_str(), node["access_type"].as_str(), node["attached_condition"].as_str()) {
                if access == "ALL" || access == "index" {
                    let refs = mysql_columns(condition);
                    let columns: Vec<String> = unique(refs.iter().filter(|(t, _)| t == name).map(|(_, c)| c.clone()).collect());
                    let table = tables.get(name).cloned().unwrap_or_else(|| name.to_string());
                    let keys = leading.get(&table);
                    let served = node["possible_keys"].as_array().is_some_and(|possible| possible.iter().filter_map(Value::as_str).any(|k| keys.and_then(|keys| keys.get(k)).is_some_and(|first| columns.contains(first))));
                    if !columns.is_empty() && !served {
                        let alias = Some(name.to_string()).filter(|n| *n != table);
                        out.push(Scan { table, alias, join: refs.iter().any(|(t, _)| t != name), condition: None, columns });
                    }
                }
            }
            fields.values().for_each(|v| mysql_node(v, tables, leading, out));
        }
        _ => {}
    }
}

/// The columns a MySQL condition reads, each with the name of its table: `` `db`.`t`.`c` ``, or
/// `` `t`.`c` `` in a condition MySQL writes without the database.
fn mysql_columns(condition: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut names: Vec<String> = Vec::new();
    let mut chars = condition.chars().peekable();
    let flush = |names: &mut Vec<String>, out: &mut Vec<(String, String)>| {
        if names.len() >= 2 {
            out.push((names[names.len() - 2].clone(), names[names.len() - 1].clone()));
        }
        names.clear();
    };
    while let Some(c) = chars.next() {
        if c == '`' {
            let mut name = String::new();
            while let Some(c) = chars.next() {
                if c == '`' {
                    if chars.peek() == Some(&'`') {
                        chars.next();
                        name.push('`');
                        continue;
                    }
                    break;
                }
                name.push(c);
            }
            names.push(name);
            if chars.peek() == Some(&'.') {
                chars.next();
                continue;
            }
            flush(&mut names, &mut out);
        } else if c == '\'' {
            // A string literal, whose text is no name.
            while let Some(c) = chars.next() {
                if c == '\\' {
                    chars.next();
                } else if c == '\'' {
                    if chars.peek() == Some(&'\'') {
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
    out
}

/// The tables a MySQL statement names, each by the name the plan gives it, read off the statement
/// as MySQL rewrote it (the note `explain` leaves), where each table is written
/// `` `database`.`table` ``, and then its alias where it has one.
pub fn mysql_aliases(rewritten: &str, database: &str) -> HashMap<String, String> {
    // The text as names between backquotes and what comes between them.
    let mut pieces: Vec<(bool, String)> = Vec::new();
    let mut chars = rewritten.chars().peekable();
    let mut text = String::new();
    while let Some(c) = chars.next() {
        if c != '`' {
            text.push(c);
            continue;
        }
        pieces.push((false, std::mem::take(&mut text)));
        let mut name = String::new();
        while let Some(c) = chars.next() {
            if c == '`' {
                if chars.peek() == Some(&'`') {
                    chars.next();
                    name.push('`');
                    continue;
                }
                break;
            }
            name.push(c);
        }
        pieces.push((true, name));
    }
    pieces.push((false, text));
    let mut out = HashMap::new();
    for i in 0..pieces.len() {
        // `database` `.` `table`, not itself the start of `database`.`table`.`column`.
        let at = |k: usize| pieces.get(i + k);
        let (Some((true, db)), Some((false, dot)), Some((true, table))) = (at(0), at(1), at(2)) else { continue };
        if db != database || dot != "." || at(3).is_some_and(|(_, t)| t.starts_with('.')) || (i > 0 && pieces[i - 1].1.ends_with('.')) {
            continue;
        }
        let alias = match (at(3), at(4), at(5)) {
            (Some((false, space)), Some((true, alias)), next) if space == " " && !next.is_some_and(|(_, t)| t.starts_with('.')) => alias.clone(),
            _ => table.clone(),
        };
        out.insert(alias, table.clone());
        out.entry(table.clone()).or_insert_with(|| table.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn placeholders(names: &[&str]) -> HashMap<String, String> {
        names.iter().enumerate().map(|(i, n)| (format!("${}", i + 1), format!(":{n}"))).collect()
    }

    #[test]
    fn a_postgres_filter_no_index_serves_is_reported_with_its_placeholders() {
        let plan = json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "calls", "Alias": "calls", "Disabled": true, "Filter": "(status = $1)"}}]);
        assert_eq!(postgres(&plan, &placeholders(&["status"])), [Scan { table: "calls".into(), alias: None, join: false, condition: Some("status = :status".into()), columns: vec![] }]);
        assert_eq!(postgres(&plan, &placeholders(&["status"]))[0].message("Postgres"), "Postgres reads every row of calls: no index serves its filter status = :status");
    }

    #[test]
    fn a_postgres_join_to_a_narrowed_side_is_reported_and_an_index_read_whole_to_filter_too() {
        // `select m.provider, count(*) from models m join calls c on c.model = m.name where m.provider = $1 group by m.provider`, on Postgres 18.
        let plan = json!([{"Plan": {"Node Type": "Aggregate", "Plans": [{"Node Type": "Hash Join", "Hash Cond": "(c.model = m.name)", "Plans": [
            {"Node Type": "Seq Scan", "Relation Name": "calls", "Alias": "c", "Disabled": true},
            {"Node Type": "Hash", "Plans": [{"Node Type": "Index Scan", "Index Name": "models_pkey", "Relation Name": "models", "Alias": "m", "Filter": "(provider = $1)"}]}
        ]}]}}]);
        let scans = postgres(&plan, &placeholders(&["provider"]));
        assert_eq!(scans.iter().map(|s| s.message("Postgres")).collect::<Vec<_>>(), ["Postgres reads every row of calls: no index serves its join on c.model = m.name", "Postgres reads every row of models: no index serves its filter provider = :provider"]);
        assert_eq!(scans[0].named(), "c");
    }

    #[test]
    fn postgres_reports_nothing_an_index_serves_or_nothing_narrows() {
        for plan in [
            json!([{"Plan": {"Node Type": "Seq Scan", "Relation Name": "workspaces", "Alias": "workspaces", "Disabled": true}}]),
            json!([{"Plan": {"Node Type": "Limit", "Plans": [{"Node Type": "Sort", "Plans": [{"Node Type": "Bitmap Heap Scan", "Relation Name": "calls", "Alias": "calls", "Recheck Cond": "(workspace_id = $1)", "Plans": [{"Node Type": "Bitmap Index Scan", "Index Name": "calls_workspace_id_at_idx", "Index Cond": "(workspace_id = $1)"}]}]}]}}]),
            json!([{"Plan": {"Node Type": "Limit", "Plans": [{"Node Type": "Index Scan", "Index Name": "calls_pkey", "Relation Name": "calls", "Alias": "calls"}]}}]),
            json!([{"Plan": {"Node Type": "Nested Loop", "Plans": [
                {"Node Type": "Index Scan", "Relation Name": "calls", "Alias": "c", "Index Cond": "(id = $1)"},
                {"Node Type": "Index Scan", "Relation Name": "models", "Alias": "m", "Index Cond": "(name = c.model)"}
            ]}}]),
        ] {
            assert_eq!(postgres(&plan, &placeholders(&["x"])), [], "{plan}");
        }
    }

    #[test]
    fn a_bitmap_built_from_a_whole_index_is_a_whole_read() {
        let plan = json!([{"Plan": {"Node Type": "Bitmap Heap Scan", "Relation Name": "models", "Alias": "models", "Filter": "(lower(name) = $1)", "Plans": [{"Node Type": "Bitmap Index Scan", "Index Name": "models_pkey"}]}}]);
        assert_eq!(postgres(&plan, &placeholders(&["name"]))[0].condition.as_deref(), Some("lower(name) = :name"));
    }

    #[test]
    fn a_condition_keeps_parentheses_that_are_its_own() {
        let p = placeholders(&["a", "b"]);
        assert_eq!(written("((workspace_id = $1) OR (status = $2))", &p), "(workspace_id = :a) OR (status = :b)");
        assert_eq!(written("(a = $1) OR (b = $2)", &p), "(a = :a) OR (b = :b)");
        assert_eq!(written("(x = $12)", &p), "x = $12");
    }

    fn op(addr: i64, opcode: &str, p1: i64, p2: i64, p3: i64) -> Op {
        Op { addr, opcode: opcode.into(), p1, p2, p3 }
    }

    fn sample(db: i64, root: i64) -> Option<Btree> {
        let cols = |c: &[&str]| c.iter().map(|s| s.to_string()).collect();
        match (db, root) {
            (0, 2) => Some(Btree { table: "workspaces".into(), columns: cols(&["id", "name"]) }),
            (0, 4) => Some(Btree { table: "models".into(), columns: cols(&["name"]) }),
            (0, 5) => Some(Btree { table: "calls".into(), columns: cols(&["id", "workspace_id", "model", "status", "at"]) }),
            _ => None,
        }
    }

    #[test]
    fn a_sqlite_loop_that_skips_rows_on_a_test_is_a_filter() {
        // `select id from calls where status = ?1`, on SQLite 3.54.
        let ops = [op(1, "OpenRead", 0, 5, 0), op(2, "Rewind", 0, 8, 0), op(3, "Column", 0, 3, 1), op(4, "Ne", 2, 7, 1), op(5, "Rowid", 0, 3, 0), op(6, "ResultRow", 3, 1, 0), op(7, "Next", 0, 3, 0)];
        let scans = sqlite(&ops, sample);
        assert_eq!(scans, [Scan { table: "calls".into(), alias: None, join: false, condition: None, columns: vec!["status".into()] }]);
        assert_eq!(scans[0].message("SQLite"), "SQLite reads every row of calls: no index serves its filter on status");
    }

    #[test]
    fn a_sqlite_test_on_another_tables_column_is_a_join_and_a_plain_loop_is_nothing() {
        // `select w.name, c.id from workspaces w join calls c on c.model = w.name where w.id = ?1`.
        let ops = [op(1, "OpenRead", 0, 2, 0), op(2, "OpenRead", 1, 5, 0), op(4, "SeekRowid", 0, 13, 1), op(5, "Rewind", 1, 13, 0), op(6, "Column", 1, 2, 2), op(7, "Column", 0, 1, 3), op(8, "Ne", 3, 12, 2), op(9, "Column", 0, 1, 4), op(10, "Rowid", 1, 5, 0), op(11, "ResultRow", 4, 2, 0), op(12, "Next", 1, 6, 0)];
        assert_eq!(sqlite(&ops, sample)[0].message("SQLite"), "SQLite reads every row of calls: no index serves its join on model");
        // `select id, name from workspaces`.
        let ops = [op(1, "OpenRead", 0, 2, 0), op(2, "Rewind", 0, 7, 0), op(3, "Rowid", 0, 1, 0), op(4, "Column", 0, 1, 2), op(5, "ResultRow", 1, 2, 0), op(6, "Next", 0, 3, 0)];
        assert_eq!(sqlite(&ops, sample), []);
    }

    #[test]
    fn a_mysql_full_scan_is_reported_unless_an_index_it_could_use_starts_with_the_condition() {
        let tables: HashMap<String, String> = [("m", "models"), ("c", "calls"), ("calls", "calls"), ("models", "models")].into_iter().map(|(a, t)| (a.into(), t.into())).collect();
        let leading: HashMap<String, HashMap<String, String>> = [("models", vec![("PRIMARY", "name")]), ("calls", vec![("PRIMARY", "id"), ("workspace_id", "workspace_id"), ("model", "model")])].into_iter().map(|(t, ks)| (t.to_string(), ks.into_iter().map(|(k, c)| (k.to_string(), c.to_string())).collect())).collect();
        let plan = json!({"query_block": {"nested_loop": [
            {"table": {"table_name": "m", "access_type": "ALL", "possible_keys": ["PRIMARY"], "attached_condition": "(`sample`.`m`.`provider` = '0')"}},
            {"table": {"table_name": "c", "access_type": "ref", "possible_keys": ["model"], "key": "model"}}
        ]}});
        assert_eq!(mysql(&plan, &tables, &leading)[0].message("MySQL"), "MySQL reads every row of models: no index serves its filter on provider");
        let served = json!({"query_block": {"table": {"table_name": "calls", "access_type": "index", "possible_keys": ["workspace_id"], "attached_condition": "(`sample`.`calls`.`workspace_id` > '0')"}}});
        assert_eq!(mysql(&served, &tables, &leading), []);
        let quoted = json!({"query_block": {"table": {"table_name": "calls", "access_type": "ALL", "attached_condition": "(`sample`.`calls`.`status` = '`x`.`y`')"}}});
        assert_eq!(mysql(&quoted, &tables, &leading)[0].columns, ["status"]);
    }

    #[test]
    fn mysqls_rewritten_statement_names_each_alias() {
        let aliases = mysql_aliases("/* select#1 */ select `m`.`provider` AS `provider`,count(0) AS `count(*)` from `sample`.`models` `m` join `sample`.`calls` `c` where ((`c`.`model` = `m`.`name`) and (`m`.`provider` = '0')) group by `m`.`provider`", "sample");
        assert_eq!(aliases.get("m").map(String::as_str), Some("models"));
        assert_eq!(aliases.get("c").map(String::as_str), Some("calls"));
        let bare = mysql_aliases("/* select#1 */ select `sample`.`calls`.`id` AS `id` from `sample`.`calls` where (`sample`.`calls`.`status` = '0')", "sample");
        assert_eq!(bare.len(), 1);
        assert_eq!(bare.get("calls").map(String::as_str), Some("calls"));
    }
}
