//! Compare contracts, not the SQL text, documentation, or a database's execution plans.

use super::{checked, fail, failed, Dialect, DialectVersion, Failure, Session, StatementDescriptor, Target, Window};
use crate::lsp::reading;
use reylo_migrate::{commands::compare_migrations, Error};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

pub(super) async fn compare(target: &Target, range: &str) -> i32 {
    let [database] = target.databases.as_slice() else {
        return fail("--migration takes queries from one project at a time");
    };
    let project = &database.project;
    let dialect = database.dialect;
    let url = if dialect == Dialect::Sqlite && database.given {
        match crate::named_url(&database.url) {
            Ok(url) => url,
            Err(why) => return fail(&why),
        }
    } else {
        database.url.clone()
    };
    let opts = match crate::migration_settings(project, &target.cwd, url, crate::SchemaRead::Never) {
        Ok(opts) => opts,
        Err(why) => return fail(&why),
    };
    if let Err(why) = crate::check_sessions(&opts) {
        return fail(&why);
    }
    if opts.shadow_url.as_ref().is_some_and(|url| !url.contains("://") || super::project::dialect_of(url) != Some(dialect)) {
        return fail("shadow_url must be a database URL for the same dialect as the project");
    }
    // A DSQL shadow would provision a cluster whose sessions can't take the read settings below.
    if dialect == Dialect::Postgres && reylo_migrate::db::names_dsql(&opts.url) {
        return fail("--migration doesn't support Aurora DSQL");
    }
    let outside: Vec<_> = target.inputs.iter().map(|input| outside_shadow(dialect, &input.sql)).collect();
    // Open a fresh session at each endpoint. No prepared statement or schema
    // fact from before the migration should answer for the schema after it.
    let read = async |url: String| {
        let mut session = Session::open(dialect, &url, &project.root, &project.package).await.map_err(|e| Error::new(e.to_string()))?;
        // The shadow must still be a replay of exactly its migrations, even on
        // a server where parsing a query can run a function.
        session.for_an_editor(1).await.map_err(Error::new)?;
        let version = DialectVersion { name: dialect.name().to_string(), version: session.version().to_string() };
        let mut descriptors = Vec::with_capacity(target.inputs.len());
        let mut window = Window::default();
        for (at, input) in target.inputs.iter().enumerate() {
            let result = match &outside[at] {
                Some(why) => checked(Err(Failure::Error(format!("Cannot compare this statement: {why}"))), &input.sql, &version, dialect, project),
                None => window.check(&mut session, target, at, &version).await,
            };
            let (descriptor, _) = result.map_err(|e| Error::new(failed(input, &e)))?;
            descriptors.push(descriptor);
        }
        Ok(descriptors)
    };
    let describe = |before, after| report(target, before, after);
    let comparison = crate::in_scope(opts.exclude.clone(), database.given, false, compare_migrations(opts, range, read, describe));
    let (report, code) = match comparison.await {
        Ok(result) => result,
        Err(e) => return fail(&e.message),
    };
    println!("{report}");
    code
}

fn report(target: &Target, before: Vec<StatementDescriptor>, after: Vec<StatementDescriptor>) -> (Value, i32) {
    let mut changes = Vec::new();
    let mut unchecked = Vec::new();
    for ((input, old), new) in target.inputs.iter().zip(before).zip(after) {
        if !old.diagnostics.is_empty() || !new.diagnostics.is_empty() {
            unchecked.push(json!({"file": input.file, "before": old.diagnostics, "after": new.diagnostics}));
            continue;
        }
        let delta = difference(&old, &new);
        if !delta.is_empty() {
            let mut change = Map::new();
            change.insert("file".into(), json!(input.file));
            change.extend(delta);
            changes.push(change);
        }
    }
    let checked = target.inputs.len() - unchecked.len();
    (json!({"checked": checked, "changes": changes, "unchecked": unchecked}), i32::from(!unchecked.is_empty()))
}

/// A database-qualified name can resolve to the same live object at both ends.
/// Read the query's sources: a comma can introduce a table, and on SQL Server
/// `schema.table.column` has as many parts as `database.schema.table`.
fn outside_shadow(dialect: Dialect, sql: &str) -> Option<String> {
    let d = match dialect {
        Dialect::Mysql => syntax::Dialect::Mysql,
        Dialect::Sqlserver => syntax::Dialect::SqlServer,
        _ => return None,
    };
    let mut tree = syntax::parse(d, sql);
    if dialect == Dialect::Mysql && !tree.errors.is_empty() {
        tree = crate::lsp::mysql_reading(tree, sql);
    }
    if dialect == Dialect::Mysql && tree.errors.is_empty() {
        // A routine can reach the live database even in a SELECT without a FROM.
        for (i, node) in tree.nodes.iter().enumerate() {
            match syntax::mysql::kind_name(node.kind) {
                "UseStmt" => return Some("USE changes the database.".into()),
                "TableName" | "TableNameOptWild" | "FunctionCallGeneric" => {
                    let parts = tree.children(i as syntax::NodeId);
                    if parts.get(1).is_some_and(|&dot| tree.slice(dot) == ".") {
                        return Some(mysql_database(tree.slice(parts[0])));
                    }
                }
                "CallStmt" => {
                    if let Some(issue) = reylo_migrate::sql::unreplayable(sql, reylo_migrate::Dialect::Mysql) {
                        return Some(issue.why);
                    }
                }
                _ => {}
            }
        }
        return None;
    }
    // SQL Server has a token tree, as does MySQL syntax outside the grammar.
    let tokens = reading::tokens(d, &tree, sql);
    if !tokens.iter().any(|t| t.is_punct(".") || t.is("USE")) {
        return None;
    }
    let scopes = reading::scopes(d, &tokens);
    let sources = || scopes.queries.iter().flat_map(|q| &q.sources);
    if dialect == Dialect::Mysql {
        if let Some(db) = sources().find_map(|s| s.schema.as_ref()) {
            return Some(mysql_database(db));
        }
        for t in tokens.windows(4) {
            if t[0].is_name() && t[1].is_punct(".") && t[2].is_name() && t[3].is_punct("(") {
                return Some(mysql_database(t[0].text));
            }
        }
        // INSERT and REPLACE needn't write INTO before their target.
        return reylo_migrate::sql::unreplayable(sql, reylo_migrate::Dialect::Mysql).map(|issue| issue.why);
    }
    for t in tokens.windows(5) {
        if t[0].is_name() && t[1].is_punct(".") && t[2].is_name() && t[3].is_punct(".") && t[4].is_name() {
            let (schema, table) = (reading::key(d, &t[0]), reading::key(d, &t[2]));
            if scopes.source_at(t[4].at()).is_some() || !sources().any(|s| s.key == table && s.schema.as_ref().is_none_or(|name| name == &schema)) {
                return Some(format!("it names the database {} instead of the shadow. Use schema.table.", t[0].text));
            }
        }
    }
    if tokens.iter().any(|t| t.is("USE")) || tokens.windows(2).any(|t| t[0].is_punct(".") && t[1].is_punct(".")) {
        return reylo_migrate::sql::unreplayable(sql, reylo_migrate::Dialect::Sqlserver).map(|issue| issue.why);
    }
    None
}

fn mysql_database(name: &str) -> String {
    format!("it names the database {name} instead of the shadow. Leave table and routine names unqualified.")
}

/// Neither the order a catalog returns its keys nor the order of columns in
/// a composite key changes which rows must be distinct.
fn keys(unique: &[Vec<String>]) -> BTreeSet<BTreeSet<&String>> {
    unique.iter().map(|key| key.iter().collect()).collect()
}

fn difference(old: &StatementDescriptor, new: &StatementDescriptor) -> Map<String, Value> {
    let (a, b) = (old.result.table(), new.result.table());
    let mut change = Map::new();
    let params = slots(&old.params, &new.params);
    let columns = slots(&a.columns, &b.columns);
    if !params.is_empty() {
        change.insert("params".into(), Value::Array(params));
    }
    if !columns.is_empty() {
        change.insert("columns".into(), Value::Array(columns));
    }
    if a.cardinality != b.cardinality {
        change.insert("cardinality".into(), json!({"before": a.cardinality, "after": b.cardinality}));
    }
    if a.unique != b.unique && keys(&a.unique) != keys(&b.unique) {
        change.insert("unique".into(), json!({"before": a.unique, "after": b.unique}));
    }
    if a.order != b.order {
        change.insert("order".into(), json!({"before": a.order, "after": b.order}));
    }
    if old.types != new.types {
        let (before, after) = (contract(&old.types), contract(&new.types));
        if before != after {
            change.insert("types".into(), json!({"before": before, "after": after}));
        }
    }
    change
}

/// A column comment can also appear inside a composite or as the description
/// of a JSON property. Neither changes what values a caller can receive.
fn contract(value: impl Serialize) -> Value {
    fn strip(value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(strip),
            Value::Object(object) => object.retain(|key, child| {
                match key.as_str() {
                    "comment" | "description" | "title" | "$comment" if child.is_string() => return false,
                    // A literal value, not a type or schema.
                    "const" | "enum" | "default" | "examples" | "ext" => {}
                    // The keys here are names, never annotations.
                    "properties" | "patternProperties" | "definitions" | "$defs" | "dependentSchemas" | "dependencies" => {
                        if let Value::Object(fields) = child {
                            fields.values_mut().for_each(strip);
                        }
                    }
                    _ => strip(child),
                }
                true
            }),
            _ => {}
        }
    }
    let mut value = json!(value);
    strip(&mut value);
    value
}

/// Compare by position: a rename or a reorder matters to a positional reader.
fn slots<T: Serialize + PartialEq>(old: &[T], new: &[T]) -> Vec<Value> {
    let mut changes = Vec::new();
    for index in 0..old.len().max(new.len()) {
        let (a, b) = (old.get(index), new.get(index));
        if a == b {
            continue;
        }
        let (before, after) = (contract(a), contract(b));
        if before != after {
            changes.push(json!({"index": index, "before": before, "after": after}));
        }
    }
    changes
}
