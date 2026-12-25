//! A column named with its table's schema, `dbo.orgs.id`, as the `orgs.id` it is.
//!
//! SQL Server finds the FROM item `dbo.orgs.id` reads by the table, among the items under no alias,
//! and the one `orgs.id` reads by the name each item goes by. So where every item of the batch that
//! goes by `orgs` is `dbo.orgs` itself, of one database, both names read the same column. The batch is read with the
//! shorter one, once, where it is parsed ([`crate::batch::parse`]), so that every rule that asks whose
//! a column is reads it written either way. Where another item goes by the name too, the longer one
//! stays, and so it does where two items write the name otherwise, as a database that tells names apart
//! by case reads two tables, and where the table is named as an OUTPUT names the row a write read or left.

use sqlparser::ast::{visit_expressions, visit_expressions_mut, Expr, Ident, Statement, TableFactor, Visit, Visitor};
use std::ops::ControlFlow;

/// What each FROM item goes by, with its whole name where it is a table under no alias.
#[derive(Default)]
struct Items(Vec<(String, Option<Vec<String>>)>);

impl Visitor for Items {
    type Break = ();

    fn pre_visit_table_factor(&mut self, item: &TableFactor) -> ControlFlow<()> {
        match item {
            TableFactor::Table { name, alias: None, args: None, .. } => {
                let whole: Vec<String> = name.0.iter().map(|part| part.as_ident().map_or_else(String::new, |i| i.value.clone())).collect();
                self.0.extend(whole.last().cloned().map(|table| (table, Some(whole))));
            }
            // Its own items are visited after it.
            TableFactor::NestedJoin { alias: None, .. } => {}
            item => self.0.extend(crate::levels::name(item).into_iter().map(|name| (name, None))),
        }
        ControlFlow::Continue(())
    }
}

/// The table a column's name gives, with its schema at least.
fn qualified(e: &Expr) -> Option<&[Ident]> {
    match e {
        Expr::CompoundIdentifier(parts) => parts.split_last().map(|(_, table)| table).filter(|table| table.len() > 1),
        _ => None,
    }
}

/// Shorten each such name of the batch, in place.
pub(crate) fn shorten(statements: &mut Vec<Statement>) {
    let some = visit_expressions(statements, |e| if qualified(e).is_some() { ControlFlow::Break(()) } else { ControlFlow::Continue(()) });
    if some.is_continue() {
        return;
    }
    let mut items = Items::default();
    let _ = Visit::visit(statements, &mut items);
    let _ = visit_expressions_mut(statements, |e| {
        let one = qualified(e).is_some_and(|parts| {
            let table = &parts[parts.len() - 1].value;
            if ["inserted", "deleted"].iter().any(|row| table.eq_ignore_ascii_case(row)) {
                return false;
            }
            let mut named = items.0.iter().filter(|(name, _)| name.eq_ignore_ascii_case(table)).map(|(_, whole)| whole);
            // The parts both write, from the last: a name may leave out its database.
            let same = |whole: &Vec<String>| whole.len() > 1 && whole.iter().rev().zip(parts.iter().rev()).all(|(a, b)| a.eq_ignore_ascii_case(&b.value));
            named.next().is_some_and(|first| first.as_ref().is_some_and(same) && named.all(|other| other == first))
        });
        if let (true, Expr::CompoundIdentifier(parts)) = (one, e) {
            parts.drain(..parts.len() - 2);
        }
        ControlFlow::<()>::Continue(())
    });
}

#[cfg(test)]
mod tests {
    /// `sql` as the engine reads it.
    fn read(sql: &str) -> String {
        crate::batch::parse(sql).unwrap().iter().map(|s| s.to_string()).collect::<Vec<_>>().join("; ")
    }

    #[test]
    fn a_name_with_its_tables_schema_is_the_shorter_one() {
        for (sql, short) in [
            ("SELECT dbo.orgs.id FROM dbo.orgs WHERE [dbo].[Orgs].[id] = 1", "SELECT orgs.id FROM dbo.orgs WHERE [Orgs].[id] = 1"),
            ("SELECT app.dbo.orgs.id FROM app.dbo.orgs", "SELECT orgs.id FROM app.dbo.orgs"),
            ("UPDATE dbo.orgs SET name = 'x' OUTPUT inserted.id WHERE dbo.orgs.id = 1", "UPDATE dbo.orgs SET name = 'x' OUTPUT inserted.id WHERE orgs.id = 1"),
            ("SELECT (SELECT count(*) FROM dbo.posts WHERE dbo.posts.org = dbo.orgs.id) FROM dbo.orgs", "SELECT (SELECT count(*) FROM dbo.posts WHERE posts.org = orgs.id) FROM dbo.orgs"),
        ] {
            assert_eq!(read(sql), short);
        }
    }

    #[test]
    fn a_name_another_item_goes_by_stays_whole() {
        for sql in [
            "SELECT dbo.orgs.id FROM dbo.orgs JOIN old.orgs ON old.orgs.id = dbo.orgs.id",
            "SELECT (SELECT dbo.orgs.id FROM Orgs) FROM dbo.orgs",
            // Another database's table, and one that may be another where names keep their case.
            "SELECT (SELECT count(shop.dbo.orgs.id) FROM archive.dbo.orgs) FROM shop.dbo.orgs",
            "SELECT (SELECT max(dbo.orgs.id) FROM Dbo.orgs) FROM dbo.orgs",
            "UPDATE o SET note = 'x' OUTPUT dbo.inserted.note FROM dbo.orgs AS o JOIN dbo.inserted ON dbo.inserted.id = o.id",
            "SELECT (SELECT dbo.orgs.id FROM teams orgs) FROM dbo.orgs",
            "SELECT (SELECT dbo.orgs.id FROM (SELECT 1 AS id) orgs) FROM dbo.orgs",
        ] {
            assert_eq!(read(sql), sql);
        }
    }
}
