//! What the catalog says of a table or a view of the session's database, as one document of its
//! name ([`TABLE_QUERY`]). Every reader takes what it needs from it, so a statement asks once for
//! each table it names, and a later statement that names the table asks nothing.
//!
//! Four things are asked apart from it. Which tables a write reaches turns on the foreign keys and
//! the triggers of more than the tables it names ([`crate::errors::REACH_QUERY`]). Which name of a
//! prepare's is a view's turns on the views of every schema, for a statement that names one
//! ([`crate::mysql::Views`]). Only `SHOW COLUMNS` reads a TEMPORARY table, or another database's
//! table as the session resolves its name ([`crate::mysql_labels`]). And the columns a `rows(…)`
//! parameter is inserted into are read before the statement is parsed, by what every database shares
//! ([`reylo_engine_core::structured`]), from a table of any schema.

use crate::host::{Host, Lazy};
use reylo_engine_core::api::{DbError, Reading, Scope};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The table or the view of a name (`?`, compared as the server compares names), as one JSON
/// document: its columns, the parts of its unique indexes, its enforced CHECKs and the parts of its
/// foreign keys, in no order, and a view's defining SELECT with what it reads and calls. Each key
/// names its character set, since a session under `set names binary` reads a bare one as bytes, which
/// no JSON holds, and so does the string `is_nullable` is compared with
/// ([`reylo_engine_core::structured::MYSQL_TABLE_QUERY`]).
///
/// Its CHECKs are found before their clauses are read, since `check_constraints` has no index the
/// server reads here. A foreign key's part carries the primary key of the table it references and
/// the columns there that a foreign key holds, where that table is of the session's database, and
/// matches the constraint by that table too, which lets the server seek it.
pub(crate) const TABLE_QUERY: &str = "select json_object(
  _utf8mb4'name', t.table_name, _utf8mb4'origin', if(@@lower_case_table_names = 2, lower(t.table_name), t.table_name), _utf8mb4'schema', t.table_schema, _utf8mb4'kind', t.table_type,
  _utf8mb4'definition', (select v.view_definition from information_schema.views v where v.table_schema = t.table_schema and v.table_name = t.table_name),
  _utf8mb4'reads', (select json_arrayagg(json_object(_utf8mb4'schema', u.table_schema, _utf8mb4'table', u.table_name)) from information_schema.view_table_usage u where u.view_schema = t.table_schema and u.view_name = t.table_name),
  _utf8mb4'calls', exists(select 1 from information_schema.view_routine_usage u where u.table_schema = t.table_schema and u.table_name = t.table_name),
  _utf8mb4'columns', (select json_arrayagg(json_object(_utf8mb4'place', c.ordinal_position, _utf8mb4'name', c.column_name, _utf8mb4'type', c.column_type, _utf8mb4'charset', c.character_set_name, _utf8mb4'collation', c.collation_name,
      _utf8mb4'nullable', c.is_nullable = _utf8mb4'YES', _utf8mb4'extra', c.extra, _utf8mb4'generated', c.generation_expression, _utf8mb4'comment', c.column_comment, _utf8mb4'srid', c.srs_id))
    from information_schema.columns c where c.table_schema = t.table_schema and c.table_name = t.table_name),
  _utf8mb4'keys', (select json_arrayagg(json_object(_utf8mb4'index', s.index_name, _utf8mb4'place', s.seq_in_index, _utf8mb4'column', s.column_name, _utf8mb4'prefix', s.sub_part is not null))
    from information_schema.statistics s where s.table_schema = t.table_schema and s.table_name = t.table_name and s.non_unique = 0),
  _utf8mb4'checks', (select json_arrayagg(cc.check_clause) from information_schema.table_constraints tc
    straight_join information_schema.check_constraints cc on cc.constraint_schema = tc.constraint_schema and cc.constraint_name = tc.constraint_name
    where tc.table_schema = t.table_schema and tc.table_name = t.table_name and tc.constraint_type = 'CHECK' and tc.enforced = 'YES'),
  _utf8mb4'references', (select json_arrayagg(json_object(_utf8mb4'constraint', k.constraint_name, _utf8mb4'place', k.ordinal_position, _utf8mb4'column', k.column_name, _utf8mb4'index', f.unique_constraint_name, _utf8mb4'key', k.referenced_column_name,
      _utf8mb4'primary', (select json_arrayagg(json_object(_utf8mb4'table', p.table_name, _utf8mb4'column', p.column_name, _utf8mb4'type', c.column_type)) from information_schema.statistics p
        left join information_schema.columns c on c.table_schema = p.table_schema and c.table_name = p.table_name and c.column_name = p.column_name
        where p.table_schema = k.referenced_table_schema and p.table_schema = database() and p.table_name = k.referenced_table_name and p.index_name = 'PRIMARY'),
      _utf8mb4'held', (select json_arrayagg(h.column_name) from information_schema.key_column_usage h
        where h.table_schema = k.referenced_table_schema and h.table_schema = database() and h.table_name = k.referenced_table_name and h.referenced_table_name is not null)))
    from information_schema.key_column_usage k
    left join information_schema.referential_constraints f on f.constraint_schema = k.constraint_schema and f.table_name = k.table_name and f.constraint_name = k.constraint_name
      and f.unique_constraint_catalog = k.constraint_catalog and f.unique_constraint_schema = k.referenced_table_schema and f.referenced_table_name = k.referenced_table_name
    where k.table_schema = t.table_schema and k.table_name = t.table_name and k.referenced_table_name is not null))
from information_schema.tables t where t.table_schema = database() and t.table_name = ?";

/// A table or a view of the session's database.
#[derive(Debug, Deserialize)]
pub(crate) struct Table {
    /// Its name as the catalog writes it.
    pub(crate) name: String,
    /// Its name as a prepare names a column's origin: in lower case under `lower_case_table_names`
    /// 2, where the catalog keeps the name it was made with.
    pub(crate) origin: String,
    pub(crate) schema: String,
    kind: String,
    /// A view's defining SELECT as the server stores it, every name qualified with its schema: empty
    /// where the session may not read it.
    pub(crate) definition: Option<String>,
    /// The tables and views a view reads, but those `information_schema` hides from this session,
    /// which holds no privilege on them.
    #[serde(deserialize_with = "or_default")]
    pub(crate) reads: Vec<Read>,
    /// Whether a view calls a stored function.
    pub(crate) calls: bool,
    /// In order.
    #[serde(deserialize_with = "or_default")]
    pub(crate) columns: Vec<Column>,
    #[serde(deserialize_with = "or_default")]
    keys: Vec<KeyPart>,
    /// The columns of each unique index, in lower case and in key order: none for an index with a
    /// part over an expression, which is no key of its columns alone.
    #[serde(skip)]
    pub(crate) unique: Vec<Vec<String>>,
    /// Each as `information_schema` prints it ([`crate::mysql::catalog_expr`]).
    #[serde(deserialize_with = "or_default")]
    pub(crate) checks: Vec<String>,
    #[serde(deserialize_with = "or_default")]
    pub(crate) references: Vec<Reference>,
}

/// A table or a view a view reads, as the server wrote it down when the view was made.
#[derive(Debug, Deserialize)]
pub(crate) struct Read {
    pub(crate) schema: String,
    pub(crate) table: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Column {
    place: u32,
    /// In lower case.
    pub(crate) name: String,
    /// Its full type, as `tinyint(1)` or `bigint unsigned`.
    #[serde(rename = "type", deserialize_with = "or_default")]
    pub(crate) column_type: String,
    /// None for a column that is no text, or is binary.
    pub(crate) charset: Option<String>,
    pub(crate) collation: Option<String>,
    pub(crate) nullable: bool,
    #[serde(deserialize_with = "or_default")]
    extra: String,
    /// A generated column's expression, as `information_schema` prints it ([`crate::mysql::catalog_expr`]).
    #[serde(deserialize_with = "or_default")]
    pub(crate) generated: String,
    #[serde(deserialize_with = "or_default")]
    comment: String,
    /// The SRID a spatial column's attribute fixes.
    pub(crate) srid: Option<i64>,
}

/// A column of a unique index.
#[derive(Debug, Deserialize)]
struct KeyPart {
    index: String,
    place: u32,
    /// None for a part over an expression (MySQL 8.0.13's functional indexes).
    column: Option<String>,
    /// Whether the index holds only the column's first characters or bytes (`name(10)`).
    prefix: bool,
}

/// A column of a foreign key.
#[derive(Debug, Deserialize)]
pub(crate) struct Reference {
    pub(crate) constraint: String,
    pub(crate) place: u32,
    pub(crate) column: String,
    /// The unique index it references, and the column there.
    pub(crate) index: Option<String>,
    pub(crate) key: Option<String>,
    /// The primary key of the table it references, and that table's columns a foreign key holds.
    #[serde(deserialize_with = "or_default")]
    pub(crate) primary: Vec<Referenced>,
    #[serde(deserialize_with = "or_default")]
    pub(crate) held: Vec<String>,
}

/// A column of a referenced table's primary key: its type is none where the session may not read it.
#[derive(Debug, Deserialize)]
pub(crate) struct Referenced {
    pub(crate) table: String,
    pub(crate) column: String,
    #[serde(rename = "type", deserialize_with = "or_default")]
    pub(crate) column_type: String,
}

/// NULL as the default: `json_arrayagg` of no row.
fn or_default<'de, D: Deserializer<'de>, T: Default + Deserialize<'de>>(d: D) -> Result<T, D::Error> {
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

impl Table {
    pub(crate) fn is_view(&self) -> bool {
        self.kind == "VIEW"
    }

    /// The column of a name, in lower case.
    pub(crate) fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|column| column.name == name)
    }

    /// Whether a unique index holds only a prefix of a column, by its name in lower case.
    pub(crate) fn prefixed(&self, column: &str) -> bool {
        self.keys.iter().any(|part| part.prefix && part.column.as_deref().is_some_and(|name| name.eq_ignore_ascii_case(column)))
    }

    /// The columns of its primary key, as the catalog writes them.
    pub(crate) fn primary(&self) -> Vec<&str> {
        self.keys.iter().filter(|part| part.index == "PRIMARY").filter_map(|part| part.column.as_deref()).collect()
    }
}

/// The name a column's full type opens with, in lower case: `bigint` of `bigint unsigned`.
pub(crate) fn data_type(column_type: &str) -> String {
    column_type.split(['(', ' ']).next().unwrap_or_default().to_ascii_lowercase()
}

impl Column {
    /// Its comment, where it has one.
    pub(crate) fn comment(&self) -> Option<String> {
        Some(&self.comment).filter(|comment| !comment.is_empty()).cloned()
    }

    /// Whether `*` and an INSERT with no column list pass over it.
    pub(crate) fn invisible(&self) -> bool {
        self.has("INVISIBLE")
    }

    /// Whether its value is an expression's, computed at each read where `VIRTUAL`: never a
    /// default's, which `extra` calls `DEFAULT_GENERATED`.
    pub(crate) fn is_generated(&self) -> bool {
        self.has("STORED GENERATED") || self.is_virtual()
    }

    pub(crate) fn is_virtual(&self) -> bool {
        self.has("VIRTUAL GENERATED")
    }

    fn has(&self, word: &str) -> bool {
        self.extra.to_ascii_uppercase().contains(word)
    }
}

/// [`TABLE_QUERY`]'s answer.
#[derive(Debug)]
enum Found {
    Listed(Table),
    /// The catalog lists no table of the name, as for a TEMPORARY one.
    Unlisted,
    /// The server refused the query, or wrote NULL for a document past its `max_allowed_packet`.
    Unread,
}

impl Found {
    fn table(&self) -> Option<&Table> {
        match self {
            Found::Listed(table) => Some(table),
            Found::Unlisted | Found::Unread => None,
        }
    }
}

impl Reading for Found {
    fn read(rows: Result<&[Vec<Value>], &DbError>) -> Found {
        let Ok(rows) = rows else { return Found::Unread };
        let Some(row) = rows.first() else { return Found::Unlisted };
        let Some(document) = row.first().and_then(Value::as_str) else { return Found::Unread };
        let table = serde_json::from_str::<Table>(document);
        debug_assert!(table.is_ok(), "the server writes a document otherwise than it is read: {table:?}");
        let Ok(mut table) = table else { return Found::Unread };
        table.columns.iter_mut().for_each(|column| column.name.make_ascii_lowercase());
        table.columns.sort_by_key(|column| column.place);
        table.keys.sort_by_cached_key(|part| (part.index.to_lowercase(), part.place));
        let columns = |key: &[KeyPart]| key.iter().map(|part| Some(part.column.as_ref()?.to_ascii_lowercase())).collect();
        table.unique = table.keys.chunk_by(|a, b| a.index == b.index).filter_map(columns).collect();
        Found::Listed(table)
    }
}

/// The tables and views a statement names, each by the name it was asked by.
#[derive(Debug, Default)]
pub(crate) struct Tables(BTreeMap<String, Arc<Found>>);

/// Those of `names`, each asked on its own, so that a later statement naming one asks nothing.
/// `None` until each is answered.
pub(crate) fn of<'n>(host: &Host, names: impl IntoIterator<Item = &'n String>) -> Lazy<Tables> {
    let mut names: Vec<&String> = names.into_iter().collect();
    names.sort_unstable();
    names.dedup();
    let found = host.read_each(TABLE_QUERY, names.iter().map(|name| vec![json!(name)]), Scope::Statement)?;
    Some(Tables(names.into_iter().cloned().zip(found).collect()))
}

impl Tables {
    /// The table a statement names: the one that answered to the name, which the catalog compares as
    /// the server does, else, for a name not asked by, the one the catalog writes so.
    pub(crate) fn get(&self, name: &str) -> Option<&Table> {
        match self.0.get(name) {
            Some(found) => found.table(),
            None => self.iter().find(|table| table.name == name),
        }
    }

    /// The table a prepare names as a column's origin.
    pub(crate) fn origin(&self, name: &str) -> Option<&Table> {
        self.iter().find(|table| table.origin == name)
    }

    /// A column, with its table, by the table's name as a prepare names an origin and its own in
    /// lower case.
    pub(crate) fn column(&self, table: &str, column: &str) -> Option<(&Table, &Column)> {
        let table = self.origin(table)?;
        Some((table, table.column(column)?))
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &Table> {
        self.0.values().filter_map(|found| found.table())
    }

    /// Whether the catalog lists each, and none is a view.
    pub(crate) fn all_stored(&self) -> bool {
        self.0.values().all(|found| found.table().is_some_and(|table| !table.is_view()))
    }

    /// Whether all the catalog lists of them was read.
    pub(crate) fn all_read(&self) -> bool {
        !self.0.values().any(|found| matches!(**found, Found::Unread))
    }

    pub(crate) fn extend(&mut self, other: Tables) {
        self.0.extend(other.0);
    }
}

#[cfg(test)]
pub(crate) mod fixture {
    //! A catalog for a test's host to answer [`super::TABLE_QUERY`] from.

    use super::{Found, Table, Tables};
    use reylo_engine_core::api::Reading;
    use serde_json::{json, Value};

    /// A table's document, as the server writes it.
    #[derive(Clone)]
    pub(crate) struct Document(Value);

    /// A table of the schema `app` with these columns, each a name and a full type, nullable and
    /// with nothing else said of it.
    pub(crate) fn table(name: &str, columns: &[(&str, &str)]) -> Document {
        let columns: Vec<Value> = columns.iter().enumerate().map(|(i, (name, ty))| json!({ "place": i + 1, "name": name, "type": ty, "charset": null, "collation": null, "nullable": true, "extra": "", "generated": "", "comment": "", "srid": null })).collect();
        // The server writes a list in no order, and NULL for one of nothing.
        Document(json!({ "name": name, "origin": name, "schema": "app", "kind": "BASE TABLE", "definition": null, "reads": null, "calls": false, "columns": columns.into_iter().rev().collect::<Vec<_>>(), "keys": null, "checks": null, "references": null }))
    }

    impl Document {
        pub(crate) fn name(&self) -> &str {
            self.0["name"].as_str().unwrap()
        }

        /// The table under `lower_case_table_names` 2, whose name a prepare gives in lower case.
        pub(crate) fn folded(mut self) -> Document {
            self.0["origin"] = json!(self.name().to_lowercase());
            self
        }

        /// A view that reads tables of its schema.
        pub(crate) fn view(mut self, definition: &str, reads: &[&str]) -> Document {
            (self.0["kind"], self.0["definition"]) = (json!("VIEW"), json!(definition));
            reads.iter().fold(self, |view, table| view.with("reads", json!({ "schema": "app", "table": table })))
        }

        /// The view reading a table of another schema too.
        pub(crate) fn beyond(self, schema: &str, table: &str) -> Document {
            self.with("reads", json!({ "schema": schema, "table": table }))
        }

        /// The view calling a stored function.
        pub(crate) fn calling(mut self) -> Document {
            self.0["calls"] = json!(true);
            self
        }

        /// The document with one more part in the list `of`.
        fn with(mut self, of: &str, part: Value) -> Document {
            match self.0[of].as_array_mut() {
                Some(parts) => parts.insert(0, part),
                None => self.0[of] = json!([part]),
            }
            self
        }

        /// The next column of a unique index.
        pub(crate) fn key(self, index: &str, column: &str) -> Document {
            let place = 1 + self.0["keys"].as_array().map_or(0, |parts| parts.iter().filter(|part| part["index"] == index).count());
            self.with("keys", json!({ "index": index, "place": place, "column": column, "prefix": false }))
        }

        /// The next column of a unique index, which holds only a prefix of it.
        pub(crate) fn prefix(self, index: &str, column: &str) -> Document {
            let mut document = self.key(index, column);
            document.0["keys"][0]["prefix"] = json!(true);
            document
        }

        /// The next part of a unique index, over an expression.
        pub(crate) fn expression(self, index: &str) -> Document {
            let mut document = self.key(index, "");
            document.0["keys"][0]["column"] = Value::Null;
            document
        }

        pub(crate) fn check(self, clause: &str) -> Document {
            self.with("checks", json!(clause))
        }

        /// A foreign key of one column to a table's whole primary key: its name, its column and that one's type.
        pub(crate) fn references(self, column: &str, (parent, key, ty): (&str, &str, &str)) -> Document {
            let constraint = format!("fk_{}", self.0["references"].as_array().map_or(0, Vec::len));
            self.with("references", json!({ "constraint": constraint, "place": 1, "column": column, "index": "PRIMARY", "key": key, "primary": [{ "table": parent, "column": key, "type": ty }], "held": null }))
        }

        /// The last foreign key, changed.
        pub(crate) fn part(mut self, change: &dyn Fn(&mut Value)) -> Document {
            change(&mut self.0["references"][0]);
            self
        }

        /// A column, with what else the catalog says of it.
        pub(crate) fn column(mut self, name: &str, says: Value) -> Document {
            let column = self.0["columns"].as_array_mut().unwrap().iter_mut().find(|column| column["name"] == name).unwrap();
            for (what, value) in says.as_object().unwrap() {
                assert!(column.get(what).is_some(), "{what}");
                column[what] = value.clone();
            }
            self
        }

        pub(crate) fn read(self) -> Table {
            let Found::Listed(table) = Found::read(Ok(&[vec![Value::String(self.0.to_string())]])) else { panic!("a document of a table") };
            table
        }
    }

    /// The answer for the name a query asks, from a server that folds names or one that keeps their case.
    pub(crate) fn answer(tables: &[Document], params: &[Value], folds: bool) -> Vec<Vec<Value>> {
        let asked = params[0].as_str().unwrap();
        let named = |table: &&Document| if folds { table.name().eq_ignore_ascii_case(asked) } else { table.name() == asked };
        tables.iter().find(named).map(|table| vec![Value::String(table.0.to_string())]).into_iter().collect()
    }

    /// The tables of these names, as such a server answers them.
    pub(crate) fn tables(names: &[&str], tables: &[Document], folds: bool) -> Tables {
        Tables(names.iter().map(|name| (name.to_string(), Found::read(Ok(&answer(tables, &[json!(name)], folds))).into())).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{answer, table, Document};
    use reylo_engine_core::api::DbError;
    use reylo_engine_core::replay::{run, AnswerCache, Answerer};
    use serde_json::{json, Value};

    /// A server of these tables, which writes down each question it is asked of the catalog.
    struct Server {
        tables: Vec<Document>,
        asked: Vec<String>,
    }

    impl Answerer<crate::api::MysqlDescribe> for Server {
        type Error = String;

        fn describe(&mut self, sql: &str) -> Result<Result<crate::api::MysqlDescribe, DbError>, String> {
            let params: Vec<Value> = sql.matches('?').map(|_| json!({ "type": 8 })).collect();
            Ok(Ok(serde_json::from_value(json!({ "columns": [], "params": params })).unwrap()))
        }

        fn query(&mut self, sql: &str, params: &[Value]) -> Result<Result<Vec<Vec<Value>>, DbError>, String> {
            let (question, rows) = match sql {
                super::TABLE_QUERY => (format!("table {}", params[0].as_str().unwrap()), answer(&self.tables, params, false)),
                crate::mysql::VIEWS_QUERY => ("views".to_string(), vec![vec![json!("app"), json!("v"), json!("app"), json!(0)]]),
                reylo_engine_core::structured::MYSQL_SERVER_QUERY => ("server".to_string(), Vec::new()),
                reach if reach.starts_with("with recursive") => ("reach".to_string(), Vec::new()),
                other => (other.to_string(), Vec::new()),
            };
            self.asked.push(question);
            Ok(Ok(rows))
        }
    }

    /// Whichever of its columns, keys, checks and definition a statement's analysis reads, a table is
    /// one question, and a statement that only reads asks no other: not of its errors, nor of what it
    /// reaches.
    #[test]
    fn a_statement_asks_nothing_of_the_catalog_beside_each_table_it_names() {
        let tables: Vec<Document> = ["a", "b", "c", "d"].iter().map(|name| table(name, &[("id", "int"), ("n", "int"), ("doc", "json")]).key("PRIMARY", "id").check("(`n` > 0)")).chain([table("v", &[("id", "int"), ("n", "int")]).view("select `app`.`a`.`id` AS `id`,`app`.`a`.`n` AS `n` from `app`.`a`", &["a"])]).collect();
        for (sql, expected) in [
            ("select id, n from a where id = :id", "table a"),
            ("select a.n, b.n, c.n, d.n from a join b on b.id = a.n join c on c.id = b.n left join d on d.id = c.n where a.id = :id", "table a, table b, table c, table d"),
            ("select json_arrayagg(json_object('id', id, 'x', doc->>'$.x')) as all_of, (select max(b.n) from b) as most from a", "table a, table b"),
            ("select t.n from (select id, n from c) t join d on d.id = t.n where t.id = :id", "table c, table d"),
            ("select id from v where id = :id", "table a, table v, views"),
            ("insert into b (id, n) values (:id, :n)", "reach, table b"),
            ("update a set n = :n where id = :id", "reach, table a"),
            ("delete from a using a join b on b.id = a.n where b.id = :id", "reach, table b"),
        ] {
            let mut server = Server { tables: tables.clone(), asked: Vec::new() };
            let analysis = run::<crate::api::Mysql, _>(sql, &mut server, &mut AnswerCache::until_cleared()).unwrap();
            assert!(analysis.diagnostics.is_empty(), "{sql}: {:?}", analysis.diagnostics);
            server.asked.sort();
            assert_eq!(server.asked.join(", "), format!("{expected}, server").split(", ").collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", "), "{sql}");
        }
    }

    #[test]
    fn a_tables_lists_are_read_in_order_whatever_order_the_server_writes_them_in() {
        let read = table("t", &[("B", "bigint unsigned"), ("a", "varchar(9)"), ("c", "int")]).key("z", "c").key("Ab", "a").key("Ab", "B").key("late", "a").column("c", json!({ "extra": "STORED GENERATED INVISIBLE" })).read();
        assert_eq!(read.columns.iter().map(|column| column.name.as_str()).collect::<Vec<_>>(), ["b", "a", "c"]);
        assert_eq!(read.unique, [vec!["a", "b"], vec!["a"], vec!["c"]]);
        assert_eq!(["a", "b", "c", "d"].map(|name| read.column(name).map(|column| super::data_type(&column.column_type))), [Some("varchar".into()), Some("bigint".into()), Some("int".into()), None]);
        let c = read.column("c").unwrap();
        assert!(c.invisible() && c.is_generated() && !c.is_virtual());
        // An index with a part over an expression is no key of its columns alone.
        let over = table("t", &[("a", "int")]).key("k", "a").expression("k").key("whole", "a").read();
        assert_eq!(over.unique, [["a"]]);
    }
}
