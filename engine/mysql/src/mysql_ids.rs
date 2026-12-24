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

use crate::host::as_str;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use syntax::mysql::ast::{Expr, SelectItem, SetExpr, Statement};

/// Which values a key column holds, which a parameter's or a result column's type must hold too
/// for it to take the key's ID type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    Integer,
    Text,
}

impl Family {
    /// A column's, by its `data_type` and `column_type`: an integer but a TINYINT(1), which a
    /// client reads as a truth value, and a CHAR or a VARCHAR. Any other is no key's here.
    fn of(data_type: &str, column_type: &str) -> Option<Family> {
        match data_type.to_ascii_lowercase().as_str() {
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

/// The key each column holds, by its table as a column's origin in the prepare names it and the
/// column in lower case.
#[derive(Debug, Default)]
pub(crate) struct Keys(HashMap<(String, String), (String, Family)>);

impl Keys {
    /// The keys the rows of [`crate::mysql_params::TYPES_QUERY`] show. A table's rows may come in several answers, its own and
    /// those of the tables whose foreign keys reference it, and are read once.
    pub(crate) fn read(rows: &[Vec<Value>]) -> Keys {
        /// A part of a key: its column as the catalog writes it, and its family; for a foreign
        /// key's, the table it references, as a column's origin names it, and the column there in
        /// lower case, where the key holds to the primary key of a table of the current schema.
        struct Part<'r> {
            column: &'r str,
            family: Option<Family>,
            references: Option<(&'r str, String)>,
        }
        // Per table (as a column's origin names it, and as the catalog writes it): its primary
        // key's parts, by their place; per foreign key of it, by name, that key's parts.
        let mut primary: HashMap<(&str, &str), BTreeMap<i64, Part>> = HashMap::new();
        let mut foreign: HashMap<(&str, &str), BTreeMap<i64, Part>> = HashMap::new();
        for row in rows {
            let text = |i: usize| row.get(i).and_then(as_str);
            let number = |i: usize| row.get(i).and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()));
            let (Some(table), Some(catalog), Some(column), Some(position)) = (text(12), text(13), text(1), number(11)) else { continue };
            let family = text(2).zip(text(3)).and_then(|(data_type, column_type)| Family::of(data_type, column_type));
            if let Some(name) = text(14) {
                let local = number(18) == Some(1) || row.get(18).and_then(Value::as_bool) == Some(true);
                let references = match (text(15), text(16), text(17)) {
                    (Some(parent), Some(key), Some("PRIMARY")) if local => Some((parent, key.to_ascii_lowercase())),
                    _ => None,
                };
                foreign.entry((table, name)).or_default().insert(position, Part { column, family, references });
            } else {
                primary.entry((table, catalog)).or_default().insert(position, Part { column, family, references: None });
            }
        }
        // Per table and column in lower case, how many foreign keys hold it.
        let mut holding: HashMap<(&str, String), usize> = HashMap::new();
        for ((table, _), parts) in &foreign {
            for part in parts.values() {
                *holding.entry((table, part.column.to_ascii_lowercase())).or_default() += 1;
            }
        }
        // Per table, its primary key where it is one column: the column in lower case, its name
        // as the catalog writes it, and its family. A key a foreign key holds serves both, and
        // names no values, nor does a key to it.
        let mut single: HashMap<&str, (String, String, Option<Family>)> = HashMap::new();
        for ((table, catalog), parts) in &primary {
            let mut parts = parts.iter();
            if let (Some((1, Part { column, family, .. })), None) = (parts.next(), parts.next()) {
                single.insert(table, (column.to_ascii_lowercase(), format!("{}.{}", quoted(catalog), quoted(column)), *family));
            }
        }
        let own: HashMap<&str, (String, String, Family)> = single
            .iter()
            .filter(|(table, (column, _, _))| !holding.contains_key(&(**table, column.clone())))
            .filter_map(|(table, (column, name, family))| Some((*table, (column.clone(), name.clone(), (*family)?))))
            .collect();
        let mut keys = Keys::default();
        for (table, (column, name, family)) in &own {
            keys.0.insert((table.to_string(), column.clone()), (name.clone(), *family));
        }
        for ((table, _), parts) in &foreign {
            let mut parts = parts.iter();
            let (Some((1, Part { column, family: Some(family), references: Some((parent, key)) })), None) = (parts.next(), parts.next()) else { continue };
            let column = column.to_ascii_lowercase();
            // One foreign key's alone; a table's own primary key a foreign key holds is neither's.
            if holding.get(&(*table, column.clone())) != Some(&1) || single.get(table).is_some_and(|(c, _, _)| *c == column) {
                continue;
            }
            if let Some((_, name, _)) = own.get(parent).filter(|(c, _, f)| c == key && f == family) {
                keys.0.insert((table.to_string(), column), (name.clone(), *family));
            }
        }
        keys
    }

    /// The key a column holds, by its table as a column's origin in the prepare names it and the
    /// column, and the family of values it holds.
    pub(crate) fn of(&self, table: &str, column: &str) -> Option<&(String, Family)> {
        self.0.get(&(table.to_string(), column.to_ascii_lowercase()))
    }
}

/// Which of a statement's result columns, by the names of the columns they read, read a column of a
/// FROM item bare, so that the column the prepare names as its origin is the one whose values it
/// holds: a select list's column reference, renamed or not, and a wildcard's columns, of a SELECT
/// with no WITH and no set operation, whose origins the prepare names
/// ([`crate::mysql_params::traced_from`]). Not a cast of one, which the prepare names the same origin
/// for, nor a column a USING join merges, or any under a NATURAL one, which is either side's, but
/// where the statement names its table (`p.id`, `p.*`).
pub(crate) fn bare_columns(statement: &Statement, columns: &[&str]) -> Vec<bool> {
    let mut out = vec![false; columns.len()];
    let Statement::Query(q) = statement else { return out };
    let SetExpr::Select(select) = q.body.as_ref() else { return out };
    if q.with.is_some() {
        return out;
    }
    let (mut using, mut natural) = (Vec::new(), false);
    select.from.iter().for_each(|item| crate::mysql_nulls::merged(item, &mut using, &mut natural));
    let own = |name: &str| !natural && !using.iter().any(|merged| merged.eq_ignore_ascii_case(name));
    let widths: Vec<Option<usize>> = select.projection.iter().map(|item| (!matches!(item, SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(..))).then_some(1)).collect();
    for (item, place) in select.projection.iter().zip(reylo_engine_core::analysis::places(&widths, columns.len())) {
        let Some(place) = place else { continue };
        for i in place {
            out[i] = match item {
                SelectItem::Wildcard(_) => own(columns[i]),
                SelectItem::QualifiedWildcard(..) => true,
                SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => match e {
                    Expr::Identifier(name) => own(&name.value) && !crate::mysql::is_variable(e),
                    Expr::CompoundIdentifier(parts) => parts.len() > 1,
                    _ => false,
                },
                _ => false,
            };
        }
    }
    out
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
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn primary(table: &str, column: &str, position: i64, ty: &str) -> Vec<Value> {
        let data_type = ty.split('(').next().unwrap().split(' ').next().unwrap();
        json!([null, column, data_type, ty, null, null, null, null, null, null, null, position, table.to_lowercase(), table, null, null, null, null, null]).as_array().unwrap().clone()
    }

    pub(crate) fn foreign(table: &str, column: &str, position: i64, ty: &str, name: &str, parent: &str, key: &str, unique: &str, local: bool) -> Vec<Value> {
        let data_type = ty.split('(').next().unwrap().split(' ').next().unwrap();
        json!([null, column, data_type, ty, null, null, null, null, null, null, null, position, table.to_lowercase(), table, name, parent.to_lowercase(), key, unique, if local { 1 } else { 0 }]).as_array().unwrap().clone()
    }

    fn named(keys: &Keys, table: &str, column: &str) -> Option<String> {
        keys.of(table, column).map(|(name, _)| name.clone())
    }

    #[test]
    fn a_single_column_primary_key_and_a_foreign_key_to_it_name_their_values() {
        let rows = vec![
            primary("authors", "id", 1, "int"),
            primary("Posts", "ID", 1, "bigint unsigned"),
            foreign("Posts", "author_id", 1, "int", "posts_author", "authors", "id", "PRIMARY", true),
            // A junction table's columns are its foreign keys', its key being two columns.
            primary("tags", "id", 1, "varchar(20)"),
            primary("post_tags", "post", 1, "bigint unsigned"),
            primary("post_tags", "tag", 2, "varchar(20)"),
            foreign("post_tags", "post", 1, "bigint unsigned", "pt_post", "Posts", "ID", "PRIMARY", true),
            foreign("post_tags", "tag", 1, "varchar(20)", "pt_tag", "tags", "id", "PRIMARY", true),
        ];
        let keys = Keys::read(&rows);
        assert_eq!(named(&keys, "authors", "ID").as_deref(), Some("authors.id"));
        assert_eq!(named(&keys, "posts", "id").as_deref(), Some("Posts.ID"));
        assert_eq!(named(&keys, "posts", "author_id").as_deref(), Some("authors.id"));
        assert_eq!(named(&keys, "post_tags", "post").as_deref(), Some("Posts.ID"));
        assert_eq!(named(&keys, "post_tags", "tag").as_deref(), Some("tags.id"));
        assert_eq!(keys.of("tags", "id").map(|(_, f)| *f), Some(Family::Text));
    }

    #[test]
    fn no_key_is_read_from_what_the_catalog_leaves_out_or_from_a_key_of_two_roles() {
        let rows = vec![
            // A key of two columns, the second hidden from key_column_usage but not statistics.
            primary("pairs", "x", 1, "int"),
            primary("pairs", "y", 2, "int"),
            foreign("child", "pair_x", 1, "int", "c_pair", "pairs", "x", "PRIMARY", true),
            // A key column the account may not read has no type here.
            json!([null, "id", null, null, null, null, null, null, null, null, null, 1, "hidden", "hidden", null, null, null, null, null]).as_array().unwrap().clone(),
            foreign("child", "hidden_id", 1, "int", "c_hidden", "hidden", "id", "PRIMARY", true),
            // A table's own key that is a foreign key too is neither, nor is a key to it.
            primary("users", "id", 1, "int"),
            primary("profiles", "user_id", 1, "int"),
            foreign("profiles", "user_id", 1, "int", "p_user", "users", "id", "PRIMARY", true),
            foreign("child", "profile", 1, "int", "c_profile", "profiles", "user_id", "PRIMARY", true),
            // Two foreign keys hold one column.
            foreign("child", "twice", 1, "int", "c_twice_a", "users", "id", "PRIMARY", true),
            foreign("child", "twice", 1, "int", "c_twice_b", "users", "id", "PRIMARY", true),
            // A column of a foreign key of two columns.
            foreign("child", "a", 1, "int", "c_pair2", "pairs", "x", "PRIMARY", true),
            foreign("child", "b", 2, "int", "c_pair2", "pairs", "y", "PRIMARY", true),
            // A key to a unique key, not the primary; one to another schema; one to a column of no
            // key's family; one of another family than its key's.
            foreign("child", "unique_ref", 1, "int", "c_unique", "users", "id", "users_id", true),
            foreign("child", "elsewhere", 1, "int", "c_elsewhere", "users", "id", "PRIMARY", false),
            primary("flags", "on", 1, "tinyint(1)"),
            foreign("child", "flag", 1, "tinyint(1)", "c_flag", "flags", "on", "PRIMARY", true),
            foreign("child", "text_user", 1, "varchar(10)", "c_text", "users", "id", "PRIMARY", true),
        ];
        let keys = Keys::read(&rows);
        for column in ["x", "y"] {
            assert_eq!(named(&keys, "pairs", column), None, "{column}");
        }
        for column in ["pair_x", "hidden_id", "profile", "twice", "a", "b", "unique_ref", "elsewhere", "flag", "text_user"] {
            assert_eq!(named(&keys, "child", column), None, "{column}");
        }
        assert_eq!(named(&keys, "profiles", "user_id"), None);
        assert_eq!(named(&keys, "users", "id").as_deref(), Some("users.id"));
        assert_eq!(named(&keys, "flags", "on"), None);
    }

    #[test]
    fn a_result_column_is_bare_where_the_select_list_reads_a_column_whole() {
        let named = |sql: &str, columns: &[&str]| bare_columns(&crate::mysql::parse_default(sql).unwrap().remove(0), columns);
        let bare = |sql: &str, count: usize| named(sql, &vec!["id"; count]);
        assert_eq!(bare("select id, p.writer as w, cast(id as signed), id + 0, (id), @v, 1 from posts p", 7), [true, true, false, false, false, false, false]);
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
    fn a_key_names_its_table_and_column_apart_however_they_are_spelled() {
        assert_eq!(quoted("posts"), "posts");
        assert_eq!(quoted("a.b"), "`a.b`");
        assert_eq!(quoted("1st"), "`1st`");
        assert_eq!(quoted("café"), "`café`");
        assert_eq!(quoted("x`y"), "`x``y`");
        let rows = vec![primary("a.b", "c", 1, "int"), primary("a", "b.c", 1, "int")];
        let keys = Keys::read(&rows);
        assert_ne!(named(&keys, "a.b", "c"), named(&keys, "a", "b.c"));
    }
}
