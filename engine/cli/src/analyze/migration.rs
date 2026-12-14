//! Compare contracts, not the SQL text, documentation, or a database's execution plans.

use super::{fail, failed, Dialect, DialectVersion, Session, StatementDescriptor, Target, Window};
use reylo_migrate::{commands::compare_migrations, Error};
use serde::Serialize;
use serde_json::{json, Map, Value};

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
            let (descriptor, _) = window.check(&mut session, target, at, &version).await.map_err(|e| Error::new(failed(input, &e)))?;
            descriptors.push(descriptor);
        }
        Ok(descriptors)
    };
    let comparison = crate::in_scope(opts.exclude.clone(), database.given, false, compare_migrations(opts, range, read));
    let (before, after) = match comparison.await {
        Ok(pair) => pair,
        Err(e) => return fail(&e.message),
    };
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
    println!("{}", json!({"checked": checked, "changes": changes, "unchecked": unchecked}));
    i32::from(!unchecked.is_empty())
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
    if a.unique != b.unique {
        change.insert("unique".into(), json!({"before": a.unique, "after": b.unique}));
    }
    if a.order != b.order {
        change.insert("order".into(), json!({"before": a.order, "after": b.order}));
    }
    if old.types != new.types {
        change.insert("types".into(), json!({"before": old.types, "after": new.types}));
    }
    change
}

/// Compare by position: a rename or a reorder matters to a positional reader.
fn slots<T: Serialize + PartialEq>(old: &[T], new: &[T]) -> Vec<Value> {
    let mut changes = Vec::new();
    for index in 0..old.len().max(new.len()) {
        let (a, b) = (old.get(index), new.get(index));
        if a == b {
            continue;
        }
        let mut before = json!(a);
        let mut after = json!(b);
        for slot in [&mut before, &mut after] {
            if let Some(object) = slot.as_object_mut() {
                object.remove("comment");
            }
        }
        if before != after {
            changes.push(json!({"index": index, "before": before, "after": after}));
        }
    }
    changes
}
