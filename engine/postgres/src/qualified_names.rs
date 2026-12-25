//! A column named with its table's schema, `app.orgs.id`, as the `orgs.id` it is.
//!
//! The server finds the FROM item `app.orgs.id` reads by the relation, among the items under no
//! alias (`scanNameSpaceForRelid`), and the one `orgs.id` reads by the name each item goes by
//! (`scanNameSpaceForRefname`), in the nearest query that has one either way. So where every item of
//! the statement that goes by `orgs` is `app.orgs` itself, both names read the same column. The
//! parse is read with the shorter one, once, where every parse of the engine is made
//! ([`crate::stack::view`]), so that every rule that asks whose a column is reads it written either
//! way. Where another item goes by the name too, the longer one stays.

use syntax::postgres::generated_names::{f, t};
use syntax::postgres::nodes::V;

/// Shorten each such name under `list`, the grammar's list of statements of `sql`, in place.
pub fn shorten(sql: &str, list: &V) {
    if !may_name_a_schema(sql) {
        return;
    }
    // What each item goes by, with its schema where it is a table under no alias. A call goes by its
    // function's name in a FROM.
    let mut items: Vec<(String, Option<String>)> = Vec::new();
    let mut columns = Vec::new();
    // A walk with a stack of its own: a statement may nest deeper than the thread's stack.
    let mut pending = vec![list.clone()];
    while let Some(value) = pending.pop() {
        match &value {
            V::Node(node) => {
                match node.tag {
                    t::T_RangeVar if matches!(node.value(f::F_alias), V::Null) => items.push((node.string(f::F_relname), Some(node.string(f::F_schemaname)))),
                    t::T_Alias => items.push((node.string(f::F_aliasname), None)),
                    t::T_FuncCall => items.extend(node.value(f::F_funcname).items().last().and_then(name).map(|name| (name, None))),
                    t::T_ColumnRef => {
                        let parts = node.value(f::F_fields).items();
                        if let [.., schema, table, column] = parts.as_slice() {
                            columns.extend(name(schema).zip(name(table)).map(|(schema, table)| (schema, table.clone(), node.clone(), V::list(vec![parts[parts.len() - 2].clone(), column.clone()]))));
                        }
                    }
                    _ => {}
                }
                pending.extend(node.fields().into_iter().map(|(_, child)| child));
            }
            V::List(values) => pending.extend(values.borrow().iter().cloned()),
            _ => {}
        }
    }
    for (schema, table, column, short) in columns {
        let mut named = items.iter().filter(|(name, _)| *name == table).peekable();
        if named.peek().is_some() && named.all(|(_, of)| of.as_ref() == Some(&schema)) {
            column.set(f::F_fields, short);
        }
    }
}

/// The name a part of a longer one is; none for a `*`.
fn name(part: &V) -> Option<String> {
    match part {
        V::Node(node) if node.tag == t::T_String => Some(node.string(f::F_sval)),
        _ => None,
    }
}

/// Whether the text may hold a name of three parts: a word or a quoted name between two dots.
/// Few statements do, and the walk is for those alone.
fn may_name_a_schema(sql: &str) -> bool {
    sql.match_indices('.').any(|(at, _)| {
        let rest = sql[at + 1..].trim_start();
        let after = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').map_or("", |(_, after)| after),
            None => rest.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '$'),
        };
        after.len() < rest.len() && after.trim_start().starts_with('.')
    })
}

#[cfg(test)]
mod tests {
    /// `sql` as the engine reads it.
    fn read(sql: &str) -> String {
        crate::stack::deparse(&crate::stack::view(sql).unwrap().protobuf).unwrap()
    }

    #[test]
    fn a_name_with_its_tables_schema_is_the_shorter_one() {
        for (sql, short) in [
            ("select app.orgs.id from app.orgs where app.orgs.id = 1", "SELECT orgs.id FROM app.orgs WHERE orgs.id = 1"),
            ("select \"App\" . \"Orgs\" . id from \"App\".\"Orgs\"", "SELECT \"Orgs\".id FROM \"App\".\"Orgs\""),
            ("select app.orgs.* from app.orgs", "SELECT orgs.* FROM app.orgs"),
            ("select db.app.orgs.id from app.orgs", "SELECT orgs.id FROM app.orgs"),
            // From the same table in another query, each under no alias, and beside another table.
            ("select (select max(app.orgs.id) from app.orgs) from app.orgs, app.teams where app.teams.org_id = app.orgs.id", "SELECT (SELECT max(orgs.id) FROM app.orgs) FROM app.orgs, app.teams WHERE teams.org_id = orgs.id"),
            ("update app.orgs set name = app.orgs.name || i.name from input i where app.orgs.id = i.id returning app.orgs.name", "UPDATE app.orgs SET name = orgs.name || i.name FROM input i WHERE orgs.id = i.id RETURNING orgs.name"),
            ("insert into app.orgs (id) values (1) on conflict (id) do update set n = app.orgs.n + excluded.n", "INSERT INTO app.orgs (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET n = orgs.n + excluded.n"),
        ] {
            assert_eq!(read(sql), short);
        }
    }

    #[test]
    fn a_name_another_item_goes_by_stays_whole() {
        for sql in [
            // Another schema's table, or one of the path's, which may be another too.
            "SELECT app.orgs.id FROM app.orgs, old.orgs WHERE old.orgs.id = app.orgs.id",
            "SELECT (SELECT app.orgs.id FROM orgs) FROM app.orgs",
            // An alias, a WITH query or a function's rows, here or in a subquery.
            "SELECT (SELECT app.orgs.id FROM teams orgs) FROM app.orgs",
            "WITH orgs AS (SELECT 1 AS id) SELECT (SELECT app.orgs.id FROM orgs) FROM app.orgs",
            "SELECT (SELECT app.orgs.id FROM orgs(1)) FROM app.orgs",
            // No item of the statement at all: an expression read on its own.
            "SELECT app.orgs.id",
        ] {
            assert_eq!(read(sql), sql);
        }
    }
}
