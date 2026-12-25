//! Which columns of the current schema's tables hold a key's values, for TypeScript's ID types
//! (`identity` on a parameter and a result column, which is not part of the descriptor format): a
//! single-column PRIMARY KEY, and a column of a foreign key to one. A key is named by its table and
//! column (`posts.id`), never its database's name, so that the same schema under another name has
//! the same types, as Postgres's are named by schema and table alone.
//!
//! A column is one key's alone, as on Postgres: the table's own primary key where no foreign key
//! holds it, else the one foreign key's that holds it where that key has a single column, references
//! the whole primary key of a table of the current schema, and that key is no foreign key's itself.
//! The catalog lists only what the session's account may see, so nothing here is taken from what it
//! leaves out: a primary key's columns are its index's, which `information_schema.statistics` lists
//! whole to an account that may read any column of the table, where `key_column_usage` leaves out
//! the columns the account may not read; a column's foreign keys are those `key_column_usage` lists
//! of it, all of them wherever the account may read the column, which its type, read beside it,
//! shows; and a key's column whose type the catalog does not give is no key's.

use crate::mysql_tables::{data_type, Column, Table};
use syntax::mysql::ast::{Expr, SelectItem, SetExpr, Statement};

/// Which values a key column holds, which a parameter's or a result column's type must hold too
/// for it to take the key's ID type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    Integer,
    Text,
}

impl Family {
    /// A column's, by its full type: an integer but a TINYINT(1), which a client reads as a truth
    /// value, and a CHAR or a VARCHAR. Any other is no key's here.
    fn of(column_type: &str) -> Option<Family> {
        match data_type(column_type).as_str() {
            "tinyint" if column_type.to_ascii_lowercase().starts_with("tinyint(1)") => None,
            "tinyint" | "smallint" | "mediumint" | "int" | "bigint" => Some(Family::Integer),
            "char" | "varchar" => Some(Family::Text),
            _ => None,
        }
    }

    /// Whether a type the analysis gives a parameter or a result column holds this family's values.
    pub(crate) fn holds(self, ty: &crate::types::Type) -> bool {
        matches!((self, &ty.kind), (Family::Integer, crate::types::Kind::Integer(_)) | (Family::Text, crate::types::Kind::String(_)))
    }
}

/// The key a column of `table` holds, and the family of values it holds.
pub(crate) fn key(table: &Table, column: &Column) -> Option<(String, Family)> {
    let family = Family::of(&column.column_type)?;
    let is = |name: &str| name.eq_ignore_ascii_case(&column.name);
    let primary = table.primary();
    let own = matches!(primary.as_slice(), [only] if is(only));
    let mut holding = table.references.iter().filter(|part| is(&part.column));
    match (holding.next(), holding.next()) {
        (None, _) if own => Some((named(&table.name, primary[0]), family)),
        // One foreign key's alone; a table's own primary key a foreign key holds is neither's.
        (Some(part), None) if !own => {
            let whole = part.place == 1 && !table.references.iter().any(|other| other.constraint == part.constraint && other.place != 1);
            let [parent] = part.primary.as_slice() else { return None };
            let is = |name: &str| name.eq_ignore_ascii_case(&parent.column);
            // A key a foreign key holds serves both, and names no values, nor does a key to it.
            let referenced = part.index.as_deref() == Some("PRIMARY") && part.key.as_deref().is_some_and(is) && !part.held.iter().any(|held| is(held));
            (whole && referenced && Family::of(&parent.column_type) == Some(family)).then(|| (named(&parent.table, &parent.column), family))
        }
        _ => None,
    }
}

fn named(table: &str, column: &str) -> String {
    format!("{}.{}", quoted(table), quoted(column))
}

/// How a select list reads a column of a FROM item bare ([`column_reads`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ColumnRead {
    /// Whether it names its table (`p.id`, `p.*`).
    pub named: bool,
    /// Whether a wildcard reads it.
    pub wildcard: bool,
}

impl ColumnRead {
    /// Whether the column the prepare names as its origin is the one whose values it holds, over a
    /// FROM that holds a view (`viewed`) or none. A wildcard's column of a view MySQL materializes
    /// names the view's base table with the view's own name for the column (`v.*` of `select other as
    /// doc from t group by …` reads `t.doc`), as a derived table's does.
    pub(crate) fn traced(self, viewed: bool) -> bool {
        !(self.wildcard && viewed)
    }
}

/// How each of a statement's `count` result columns reads a column of a FROM item bare, where it
/// does, so that the prepare names the column it reads as its origin ([`ColumnRead::traced`]): a
/// select list's column reference, renamed or in parentheses or not, and a wildcard's columns, of a
/// SELECT with no WITH and no set operation ([`crate::mysql_params::traced_from`]). Not a cast of
/// one, which the prepare names the same origin for. Of a column a USING or a NATURAL join merges,
/// the prepare names the side its values are read from, the right one's under a RIGHT join.
pub(crate) fn column_reads(statement: &Statement, count: usize) -> Vec<Option<ColumnRead>> {
    let mut out = vec![None; count];
    let Statement::Query(q) = statement else { return out };
    let SetExpr::Select(select) = q.body.as_ref() else { return out };
    if q.with.is_some() {
        return out;
    }
    fn written(e: &Expr) -> &Expr {
        if let Expr::Nested(inner) = e { written(inner) } else { e }
    }
    let widths: Vec<Option<usize>> = select.projection.iter().map(|item| (!matches!(item, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))).then_some(1)).collect();
    for (item, place) in select.projection.iter().zip(reylo_engine_core::analysis::places(&widths, count)) {
        let read = match item {
            SelectItem::Wildcard(_) => Some(ColumnRead { named: false, wildcard: true }),
            SelectItem::QualifiedWildcard(..) => Some(ColumnRead { named: true, wildcard: true }),
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => match written(e) {
                e @ Expr::Identifier(_) => (!crate::mysql::is_variable(e)).then_some(ColumnRead { named: false, wildcard: false }),
                Expr::CompoundIdentifier(parts) => (parts.len() > 1).then_some(ColumnRead { named: true, wildcard: false }),
                _ => None,
            },
            _ => None,
        };
        place.into_iter().flatten().for_each(|i| out[i] = read);
    }
    out
}

/// Which of a statement's result columns, by the names of the columns they read, hold the values of
/// the one table's column they read ([`column_reads`]). Not a column a USING join merges, or any under
/// a NATURAL one, which stands for both sides', but where the statement names its table.
pub(crate) fn bare_columns(statement: &Statement, columns: &[&str]) -> Vec<bool> {
    let (mut using, mut natural) = (Vec::new(), false);
    if let Statement::Query(q) = statement {
        if let SetExpr::Select(select) = q.body.as_ref() {
            select.from.iter().for_each(|item| crate::mysql_nulls::merged(item, &mut using, &mut natural));
        }
    }
    let own = |name: &str| !natural && !using.iter().any(|merged| merged.eq_ignore_ascii_case(name));
    column_reads(statement, columns.len()).into_iter().zip(columns).map(|(read, name)| read.is_some_and(|read| read.named || own(name))).collect()
}

/// A name as a key's name writes it: as it is where it is a plain identifier, else in backquotes,
/// so that no two tables' and columns' names make the same text.
fn quoted(name: &str) -> String {
    let plain = name.bytes().next().is_some_and(|b| b.is_ascii_alphabetic()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if plain {
        name.to_string()
    } else {
        format!("`{}`", name.replace('`', "``"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mysql_tables::fixture::{table, Document};
    use serde_json::{json, Value};

    /// `table`'s document with its columns, each a name and a type, and its primary key.
    fn keyed(name: &str, columns: &[(&str, &str)], primary: &[&str]) -> Document {
        primary.iter().fold(table(name, columns), |table, column| table.key("PRIMARY", column))
    }

    fn key_of(table: Document, column: &str) -> Option<String> {
        let table = table.read();
        key(&table, table.column(column).unwrap()).map(|(name, _)| name)
    }

    #[test]
    fn a_single_column_primary_key_and_a_foreign_key_to_it_name_their_values() {
        assert_eq!(key_of(keyed("authors", &[("ID", "int")], &["ID"]), "id").as_deref(), Some("authors.ID"));
        let posts = || keyed("Posts", &[("ID", "bigint unsigned"), ("author_id", "int")], &["ID"]).references("author_id", ("authors", "id", "int"));
        assert_eq!(key_of(posts(), "id").as_deref(), Some("Posts.ID"));
        assert_eq!(key_of(posts(), "author_id").as_deref(), Some("authors.id"));
        // A junction table's columns are its foreign keys', its key being two columns.
        let tags = || keyed("post_tags", &[("post", "bigint unsigned"), ("tag", "varchar(20)")], &["post", "tag"]).references("post", ("Posts", "ID", "bigint unsigned")).references("tag", ("tags", "id", "varchar(20)"));
        assert_eq!(key_of(tags(), "post").as_deref(), Some("Posts.ID"));
        assert_eq!(key_of(tags(), "tag").as_deref(), Some("tags.id"));
    }

    #[test]
    fn no_key_is_read_from_what_the_catalog_leaves_out_or_from_a_key_of_two_roles() {
        let child = |ty: &str| table("child", &[("c", ty)]);
        let to = |parent: &str| child("int").references("c", (parent, "id", "int"));
        assert_eq!(key_of(to("users"), "c").as_deref(), Some("users.id"));
        // A key of two columns, the second hidden from key_column_usage but not statistics.
        for column in ["x", "y"] {
            assert_eq!(key_of(keyed("pairs", &[("x", "int"), ("y", "int")], &["x", "y"]), column), None, "{column}");
        }
        let referenced = |change: &dyn Fn(&mut Value)| key_of(to("users").part(change), "c");
        let changes: [(&str, &dyn Fn(&mut Value)); 7] = [
            ("a key of two columns", &|part| part["primary"].as_array_mut().unwrap().push(json!({ "table": "users", "column": "x", "type": "int" }))),
            ("a key column the account may not read, whose type is hidden", &|part| part["primary"][0]["type"] = Value::Null),
            ("a table the account may not read, or of another schema", &|part| part["primary"] = Value::Null),
            ("a parent's key that is a foreign key too", &|part| part["held"] = json!(["ID"])),
            ("a unique key, not the primary", &|part| part["index"] = json!("users_id")),
            ("a column that is not the key's", &|part| part["key"] = json!("other")),
            ("a part of a foreign key whose first column is hidden", &|part| part["place"] = json!(2)),
        ];
        for (why, change) in changes {
            assert_eq!(referenced(change), None, "{why}");
        }
        // A table's own key that is a foreign key too, and a column two foreign keys hold.
        assert_eq!(key_of(keyed("profiles", &[("c", "int")], &["c"]).references("c", ("users", "id", "int")), "c"), None);
        assert_eq!(key_of(to("users").references("c", ("users", "id", "int")), "c"), None);
        // A column of a foreign key of two columns.
        assert_eq!(key_of(to("users").part(&|part| part["constraint"] = json!("other")).references("d", ("users", "x", "int")).part(&|part| (part["constraint"], part["place"]) = (json!("other"), json!(2))), "c"), None);
        // A column of no key's family, and one of another family than its key's.
        assert_eq!(key_of(child("tinyint(1)").references("c", ("flags", "on", "tinyint(1)")), "c"), None);
        assert_eq!(key_of(keyed("flags", &[("on", "tinyint(1)")], &["on"]), "on"), None);
        assert_eq!(key_of(child("varchar(10)").references("c", ("users", "id", "int")), "c"), None);
    }

    #[test]
    fn a_result_column_is_bare_where_the_select_list_reads_a_column_whole() {
        let named = |sql: &str, columns: &[&str]| bare_columns(&crate::mysql::parse_default(sql).unwrap().remove(0), columns);
        let bare = |sql: &str, count: usize| named(sql, &vec!["id"; count]);
        assert_eq!(bare("select id, p.writer as w, cast(id as signed), id + 0, (id), @v, 1 from posts p", 7), [true, true, false, false, true, false, false]);
        assert_eq!(bare("select *, id from posts", 3), [true, true, true]);
        assert_eq!(bare("select p.*, a.id from posts p join authors a on a.id = p.writer", 3), [true, true, true]);
        // A USING or NATURAL join merges a column under its bare name, at any depth.
        assert_eq!(bare("select id, p.id, * from posts p join authors a using (id)", 3), [false, true, false]);
        assert_eq!(bare("select id, p.id from posts p natural join authors a", 2), [false, true]);
        assert_eq!(bare("select id, p.id from authors a join (posts p join drafts d using (id)) on a.id = p.writer", 2), [false, true]);
        // Only the merged column is: the rest of the star's, and a star that names its table, are not.
        assert_eq!(named("select * from posts p join authors a using (id)", &["id", "writer", "name"]), [false, true, true]);
        assert_eq!(named("select p.* from posts p join authors a using (id)", &["id", "writer"]), [true, true]);
        assert_eq!(named("select writer, p.* from posts p natural join authors a", &["writer", "id"]), [false, true]);
        // Two wildcards' places are unknown, and so is a set operation's or a WITH's origin.
        assert_eq!(bare("select *, * from posts", 4), [false; 4]);
        assert_eq!(bare("select id from posts union select id from authors", 1), [false]);
        assert_eq!(bare("with t as (select id from posts) select id from t", 1), [false]);
        assert_eq!(bare("insert into posts (id) values (1)", 0), Vec::<bool>::new());
    }

    #[test]
    fn a_result_column_read_from_a_table_says_whether_it_names_the_table() {
        let reads = |sql: &str, count: usize| column_reads(&crate::mysql::parse_default(sql).unwrap().remove(0), count);
        let [named, unnamed, star, table_star] = [(true, false), (false, false), (false, true), (true, true)].map(|(named, wildcard)| Some(ColumnRead { named, wildcard }));
        assert_eq!(reads("select id, (p.id) as k, id + 1, @v, upper(p.id), p.* from posts p", 7), [unnamed, named, None, None, None, table_star, table_star]);
        // A merged column too, whose values are those of the side the prepare names.
        assert_eq!(reads("select id, a.id, * from posts p right join authors a using (id)", 4), [unnamed, named, star, star]);
        // An expression beside a wildcard leaves the wildcard's columns their own.
        assert_eq!(reads("select *, count(*) over () from posts", 3), [star, star, None]);
        // Beside a view, a wildcard's column may be the view's, which the prepare names as its base table's.
        assert_eq!([named, unnamed, star, table_star].map(|read| (read.unwrap().traced(false), read.unwrap().traced(true))), [(true, true), (true, true), (true, false), (true, false)]);
        assert_eq!(reads("with t as (select id from posts) select id from t", 1), [None]);
    }

    #[test]
    fn a_key_names_its_table_and_column_apart_however_they_are_spelled() {
        assert_eq!(quoted("posts"), "posts");
        assert_eq!(quoted("a.b"), "`a.b`");
        assert_eq!(quoted("1st"), "`1st`");
        assert_eq!(quoted("café"), "`café`");
        assert_eq!(quoted("x`y"), "`x``y`");
        assert_ne!(key_of(keyed("a.b", &[("c", "int")], &["c"]), "c"), key_of(keyed("a", &[("b.c", "int")], &["b.c"]), "b.c"));
    }
}
