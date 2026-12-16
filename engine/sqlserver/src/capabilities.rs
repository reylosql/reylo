//! What running a SQL Server batch may do ([`Capabilities`]), an upper bound: what its tree says it
//! does ([`crate::reads`]), and what the catalog says the objects it names set off, walked in one
//! query from each name:
//!
//! - a view reads, writes or locks its tables as the batch does the view, a synonym its object, and
//!   a system-versioned table its history table;
//! - a function reads what it references, a table what its computed columns call, and a security
//!   policy what its predicates call, on the table it filters;
//! - writing a table runs its triggers, whose code the engine does not read, so then any table may be
//!   touched and anything done; reads what its CHECK constraints call and writes the sequences its
//!   defaults take values from; checks the keys its foreign keys refer to and the keys that refer to
//!   it; writes, where the batch deletes or updates rows, the rows a foreign key's action changes;
//!   and writes each indexed view built over it.
//!
//! A view's and a function's body is read for what its references do not show: a table hint that
//! holds its locks locks what it reads, and `openquery`, `openrowset` or `opendatasource` reach past
//! the database. One whose body the server does not show (encrypted, or the session may not see
//! it), a CLR object, an extended procedure, another database's object or one no reference resolves
//! may touch any table. The batch is read-only where all this says it only reads named tables.

use crate::host::Host;
use crate::reads::{HELD, OUTSIDE};
use reylo_engine_core::api::{Analysis, Scope};
use reylo_engine_core::host::{as_str, Lazy};
use reylo_engine_core::types::{Access, Capabilities};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// `{roots}` is the batch's names, each a row of `values` `(name, access, kind)` (access 0 reads,
/// 1 locks, 2 writes; kind 0 a name in a table's place, 1 a table the batch makes, 2 a name it
/// calls), and `@P1` whether the batch deletes or updates rows. One row for each object the walk reaches from
/// each name, by the path it takes: `(id, via, access, unread, root, kind, type, schema, name,
/// definition, ms_shipped, root's schema, root's name, depth, whether the session may see every
/// object's definition, how many DDL triggers the database has)`, where `via` is the object it was reached
/// through (none for a name of the batch's, whose `root` and `kind` the row carries), `access` 3 an
/// indexed view's rows, which a write keeps up and which reads its tables, and `unread` why what it
/// reaches is unknown: `server` (a linked server's), `database` (another database's) or
/// `unresolved` (no object of the name). An object's type is the catalog's, and a system object's,
/// which the database's catalog does not list, its base type, which for a synonym would be its
/// object's.
pub const CATALOG: &str = "with roots as ( \
      select cast(r.name as nvarchar(4000)) as name, r.access, r.kind, \
        case when parsename(r.name, 4) is not null or (parsename(r.name, 3) is not null and parsename(r.name, 3) <> db_name()) then null else object_id(r.name) end as id, \
        cast(case when parsename(r.name, 4) is not null then 'server' \
          when parsename(r.name, 3) is not null and parsename(r.name, 3) <> db_name() and (r.kind <> 2 or db_id(parsename(r.name, 3)) is not null) then 'database' end as nvarchar(16)) as unread \
      from (values {roots}) r (name, access, kind)), \
    edges as ( \
      select case when o.type in ('D', 'C') then o.parent_object_id else d.referencing_id end as from_id, d.referenced_id as to_id, \
        cast(case when d.referenced_server_name is not null then 'server' \
          when d.referenced_database_name is not null and d.referenced_database_name <> db_name() then 'database' \
          when d.referenced_id is null then 'unresolved' end as nvarchar(16)) as unread, \
        case when o.type in ('V', 'IF') then 0 when o.type = 'D' then 2 else 1 end as carries, case when o.type in ('D', 'C') then 1 else 0 end as on_write \
      from sys.sql_expression_dependencies d join sys.objects o on o.object_id = d.referencing_id \
      where d.referencing_class = 1 and d.referenced_class = 1 and o.type in ('V', 'FN', 'IF', 'TF', 'D', 'C', 'U', 'SP') \
      union all select s.object_id, object_id(s.base_object_name), \
        cast(case when parsename(s.base_object_name, 4) is not null then 'server' \
          when parsename(s.base_object_name, 3) is not null and parsename(s.base_object_name, 3) <> db_name() then 'database' \
          when object_id(s.base_object_name) is null then 'unresolved' end as nvarchar(16)), 0, 0 \
      from sys.synonyms s \
      union all select t.parent_id, t.object_id, cast(null as nvarchar(16)), 2, 1 from sys.triggers t where t.parent_class = 1 and t.is_disabled = 0 \
      union all select f.referenced_object_id, f.parent_object_id, cast(null as nvarchar(16)), \
        case when @P1 = 1 and (f.delete_referential_action > 0 or f.update_referential_action > 0) then 2 else 1 end, 1 \
      from sys.foreign_keys f where f.is_disabled = 0 \
      union all select f.parent_object_id, f.referenced_object_id, cast(null as nvarchar(16)), 1, 1 from sys.foreign_keys f where f.is_disabled = 0 \
      union all select c.from_object_id, e.parent_object_id, cast(null as nvarchar(16)), case when @P1 = 1 and e.delete_referential_action = 1 then 2 else 1 end, 1 \
      from sys.edge_constraints e join sys.edge_constraint_clauses c on c.object_id = e.object_id where e.is_disabled = 0 \
      union all select c.to_object_id, e.parent_object_id, cast(null as nvarchar(16)), case when @P1 = 1 and e.delete_referential_action = 1 then 2 else 1 end, 1 \
      from sys.edge_constraints e join sys.edge_constraint_clauses c on c.object_id = e.object_id where e.is_disabled = 0 \
      union all select e.parent_object_id, c.from_object_id, cast(null as nvarchar(16)), 1, 1 \
      from sys.edge_constraints e join sys.edge_constraint_clauses c on c.object_id = e.object_id where e.is_disabled = 0 \
      union all select e.parent_object_id, c.to_object_id, cast(null as nvarchar(16)), 1, 1 \
      from sys.edge_constraints e join sys.edge_constraint_clauses c on c.object_id = e.object_id where e.is_disabled = 0 \
      union all select t.object_id, t.history_table_id, cast(null as nvarchar(16)), 0, 0 from sys.tables t where t.history_table_id is not null \
      union all select p.target_object_id, p.object_id, cast(null as nvarchar(16)), 1, 0 \
      from sys.security_predicates p join sys.security_policies s on s.object_id = p.object_id where s.is_enabled = 1 \
      union all select d.referenced_id, d.referencing_id, cast(null as nvarchar(16)), 3, 1 \
      from sys.sql_expression_dependencies d join sys.indexes i on i.object_id = d.referencing_id and i.index_id = 1 \
      where d.referencing_class = 1 and d.referenced_class = 1 and d.referenced_id is not null and objectproperty(d.referencing_id, 'IsView') = 1), \
    walk as ( \
      select r.id, cast(null as int) as via, r.access, r.unread, cast(r.name as nvarchar(4000)) as root, r.kind, 0 as depth from roots r \
      union all select e.to_id, w.id, case e.carries when 0 then case when w.access = 3 then 0 else w.access end when 1 then 0 else e.carries end, \
        e.unread, cast(null as nvarchar(4000)), -1, w.depth + 1 \
      from walk w join edges e on e.from_id = w.id \
      where w.depth < 16 and (e.on_write = 0 or w.access = 2)) \
    select w.id, w.via, w.access, w.unread, w.root, w.kind, t.type, object_schema_name(w.id), object_name(w.id), \
      case when t.type in ('V', 'FN', 'IF', 'TF') then object_definition(w.id) end, objectproperty(w.id, 'IsMSShipped'), \
      coalesce(parsename(w.root, 2), schema_name()), parsename(w.root, 1), w.depth, has_perms_by_name(db_name(), 'DATABASE', 'VIEW DEFINITION'), \
      (select count(*) from sys.triggers d where d.parent_class = 0 and d.is_disabled = 0) \
    from walk w left join sys.objects o on o.object_id = w.id \
      cross apply (select cast(coalesce(o.type, cast(objectpropertyex(w.id, 'BaseType') as char(2))) as nvarchar(4)) as type) t \
    option (maxrecursion 64)";

/// What the batch may do, or `None` for a statement the engine refused, of which it says nothing.
pub fn of(analysis: &Analysis, host: &Host) -> Lazy<Option<Capabilities>> {
    if !analysis.diagnostics.is_empty() {
        return Some(None);
    }
    // A batch the parser does not read may do anything.
    let Some(statements) = crate::batch::parse(&analysis.rewritten.sql) else {
        let mut everything = Capabilities { ddl: true, transaction: true, session: true, external: true, ..Capabilities::default() };
        everything.unknown_tables();
        return Some(Some(everything));
    };
    let reading = crate::reads::read(&statements);
    let mut capabilities = Capabilities { ddl: reading.ddl, transaction: reading.transaction, session: reading.session, external: reading.external, ..Capabilities::default() };
    for (name, access) in &reading.temporary {
        capabilities.touch(name.clone(), *access);
    }
    let mut unknown = reading.unread || reading.unknown;
    let roots: Vec<String> = reading
        .named
        .iter()
        .map(|(name, access)| (name, *access, 0))
        .chain(reading.made.iter().map(|name| (name, Access::Write, 1)))
        .chain(reading.called.iter().map(|(name, access)| (name, *access, 2)))
        .map(|(name, access, kind)| format!("(N'{}', {}, {kind})", name.replace('\'', "''"), level(access)))
        .collect();
    if !roots.is_empty() {
        match host.query(&CATALOG.replace("{roots}", &roots.join(", ")), vec![json!(reading.cascades)], Scope::Statement)? {
            Ok(rows) => unknown |= reached(&rows, reading.ddl, &mut capabilities),
            // A catalog the session may not read says nothing of what the names are.
            Err(_) => unknown = true,
        }
    }
    if unknown {
        capabilities.unknown_tables();
    }
    Some(Some(capabilities))
}

/// The number the catalog query takes for an access.
fn level(access: Access) -> i64 {
    match access {
        Access::Read => 0,
        Access::Readlock => 1,
        Access::Write => 2,
    }
}

/// One row of [`CATALOG`].
struct Reached<'a> {
    id: Option<i64>,
    via: Option<i64>,
    access: Access,
    unread: Option<&'a str>,
    kind: i64,
    ty: Option<&'a str>,
    name: Option<String>,
    definition: Option<&'a str>,
    shipped: bool,
    root: Option<String>,
    depth: i64,
    /// Whether the session sees the whole catalog: without VIEW DEFINITION, a login sees no
    /// security policy, nor the keys and triggers of a table it holds no permission on.
    seen: bool,
    ddl_triggers: i64,
}

/// The tables the rows name into `capabilities`, and its flags; whether it may also touch tables
/// they cannot name.
fn reached(rows: &[Vec<Value>], ddl: bool, capabilities: &mut Capabilities) -> bool {
    fn int(v: Option<&Value>) -> Option<i64> {
        v.and_then(|v| v.as_i64().or_else(|| as_str(v)?.trim().parse().ok()))
    }
    fn text(v: Option<&Value>) -> Option<&str> {
        v.and_then(as_str).map(str::trim).filter(|s| !s.is_empty())
    }
    let rows: Vec<Reached> = rows
        .iter()
        .map(|r| Reached {
            id: int(r.first()),
            via: int(r.get(1)),
            access: match int(r.get(2)) {
                Some(1) => Access::Readlock,
                Some(2 | 3) => Access::Write,
                _ => Access::Read,
            },
            unread: text(r.get(3)),
            kind: int(r.get(5)).unwrap_or(-1),
            ty: text(r.get(6)),
            name: text(r.get(7)).zip(text(r.get(8))).map(|(schema, name)| qualified(schema, name)),
            definition: r.get(9).and_then(as_str),
            shipped: int(r.get(10)) == Some(1) || r.get(10).and_then(Value::as_bool) == Some(true),
            root: text(r.get(11)).zip(text(r.get(12))).map(|(schema, name)| qualified(schema, name)),
            depth: int(r.get(13)).unwrap_or(0),
            seen: int(r.get(14)) == Some(1),
            ddl_triggers: int(r.get(15)).unwrap_or(0),
        })
        .collect();
    let mut unknown = false;
    // The views and functions whose bodies hold locks: what is reached through them is locked.
    let mut locking: HashSet<i64> = HashSet::new();
    // Code the engine does not read may reach past the database, and any table.
    let unread = |capabilities: &mut Capabilities| capabilities.external = true;
    for row in &rows {
        // A catalog the session does not see whole, and a walk cut off past its depth, may hide what
        // a name sets off.
        if !row.seen || row.depth >= 16 {
            unknown = true;
        }
        // A database's DDL trigger runs on the DDL the batch does, and its code is not read.
        if row.ddl_triggers > 0 && ddl {
            unknown = true;
            (capabilities.ddl, capabilities.transaction, capabilities.session, capabilities.external) = (true, true, true, true);
        }
        if row.unread.is_some() {
            unknown = true;
            unread(capabilities);
            continue;
        }
        let Some(id) = row.id else {
            match row.kind {
                // A table the batch makes is named as the session's default schema holds it.
                1 => {
                    if let Some(name) = &row.root {
                        capabilities.touch(name.clone(), Access::Write);
                    }
                }
                // A built-in function, or a column's method.
                2 => {}
                _ => unknown = true,
            }
            continue;
        };
        match row.ty {
            // Another database's object, which this one's catalog does not hold.
            None => {
                unknown = true;
                unread(capabilities);
            }
            Some("U" | "S" | "IT" | "SO") => {}
            Some("V" | "FN" | "IF" | "TF") if row.shipped => {}
            Some("V" | "FN" | "IF" | "TF") => match row.definition.map(words) {
                Some(Some(body)) => {
                    if body.iter().any(|w| HELD.iter().any(|h| w.eq_ignore_ascii_case(h))) {
                        locking.insert(id);
                    }
                    // Another server's data, or an extended procedure, the one thing a function may
                    // execute: either may reach this database again, and any table.
                    if body.iter().any(|w| OUTSIDE.iter().chain(&["exec", "execute"]).any(|o| w.eq_ignore_ascii_case(o))) {
                        unknown = true;
                        unread(capabilities);
                    }
                }
                // A body the server does not show, or one the tokenizer does not read.
                _ => {
                    unknown = true;
                    unread(capabilities);
                }
            },
            Some("SN" | "SP") => {}
            // A trigger's code, which the engine does not read, may do anything.
            Some("TR" | "TA") => {
                unknown = true;
                (capabilities.ddl, capabilities.transaction, capabilities.session, capabilities.external) = (true, true, true, true);
            }
            // A CLR object or an extended procedure may reach past the database, and any table.
            Some(_) => {
                unknown = true;
                capabilities.external = true;
            }
        }
    }
    // What is reached through a locking body, and through what that reaches, is locked.
    let mut changed = !locking.is_empty();
    while changed {
        changed = false;
        for row in &rows {
            if let (Some(id), Some(via)) = (row.id, row.via) {
                if locking.contains(&via) && locking.insert(id) {
                    changed = true;
                }
            }
        }
    }
    let mut named: HashMap<String, Access> = HashMap::new();
    for row in &rows {
        let (Some(_), Some(name), Some("U" | "S" | "IT" | "SO" | "V")) = (row.id, &row.name, row.ty) else { continue };
        let mut access = row.access;
        if row.via.is_some_and(|via| locking.contains(&via)) {
            access = access.max(Access::Readlock);
        }
        let at = named.entry(name.clone()).or_insert(access);
        *at = (*at).max(access);
    }
    for (name, access) in named {
        capabilities.touch(name, access);
    }
    unknown
}

/// Each word of a module's definition outside its comments, strings and quoted names; `None` where
/// the tokenizer does not read it.
fn words(definition: &str) -> Option<Vec<String>> {
    use sqlparser::tokenizer::{Token, Tokenizer};
    let tokens = Tokenizer::new(&sqlparser::dialect::MsSqlDialect {}, &crate::batch::text(definition)).tokenize().ok()?;
    Some(tokens.into_iter().filter_map(|t| match t {
        Token::Word(w) if w.quote_style.is_none() => Some(w.value),
        _ => None,
    }).collect())
}

/// An object's name qualified by its schema, each part bare where it is a letter or an underscore
/// and then letters, digits and underscores, else in brackets, a `]` inside doubled: `dbo.users`,
/// `dbo.[order lines]`.
pub fn qualified(schema: &str, name: &str) -> String {
    let part = |p: &str| {
        let mut chars = p.chars();
        let bare = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
        if bare { p.to_string() } else { format!("[{}]", p.replace(']', "]]")) }
    };
    format!("{}.{}", part(schema), part(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reylo_engine_core::types::CapabilityTables;

    /// A row of [`CATALOG`]: the object, the one it was reached through, the access, why it is
    /// unread, the root and its kind, the object's type, schema, name and body.
    fn row(id: Option<i64>, via: Option<i64>, access: i64, unread: Option<&str>, root: Option<(&str, i64)>, ty: Option<&str>, name: Option<&str>, definition: Option<&str>) -> Vec<Value> {
        vec![json!(id), json!(via), json!(access), json!(unread), json!(root.map(|r| r.0)), json!(root.map_or(-1, |r| r.1)), json!(ty), json!(name.map(|_| "dbo")), json!(name), json!(definition), json!(0), json!("dbo"), json!(root.map(|r| r.0)), json!(1), json!(1), json!(0)]
    }

    fn caps(rows: &[Vec<Value>]) -> (Capabilities, bool) {
        let mut c = Capabilities::default();
        let unknown = reached(rows, false, &mut c);
        (c, unknown)
    }

    fn tables(c: &Capabilities) -> Vec<(String, Access)> {
        match &c.tables {
            CapabilityTables::Named(t) => t.iter().map(|(n, a)| (n.clone(), *a)).collect(),
            CapabilityTables::Unknown(_) => panic!("unknown"),
        }
    }

    #[test]
    fn a_view_reads_its_tables_and_its_hints_lock_them() {
        let plain = [row(Some(10), None, 0, None, Some(("v", 0)), Some("V"), Some("v"), Some("create view v as select id from t")), row(Some(20), Some(10), 0, None, None, Some("U"), Some("t"), None)];
        let (c, unknown) = caps(&plain);
        assert_eq!((tables(&c), unknown), (vec![("dbo.t".to_string(), Access::Read), ("dbo.v".to_string(), Access::Read)], false));
        assert!(c.only_reads());
        // A hint that holds its locks in a view's body locks what the view reads, and what it reads through another.
        let locking = [
            row(Some(10), None, 0, None, Some(("v", 0)), Some("V"), Some("v"), Some("create view v as select id from w with (updlock)")),
            row(Some(11), Some(10), 0, None, None, Some("V"), Some("w"), Some("create view w as select id from t")),
            row(Some(20), Some(11), 0, None, None, Some("U"), Some("t"), None),
        ];
        let (c, _) = caps(&locking);
        assert_eq!(tables(&c), vec![("dbo.t".to_string(), Access::Readlock), ("dbo.v".to_string(), Access::Read), ("dbo.w".to_string(), Access::Readlock)]);
        // A word in a comment or a string is no hint.
        let quiet = [row(Some(10), None, 0, None, Some(("v", 0)), Some("V"), Some("v"), Some("create view v as select 'updlock' as a, id from t -- xlock")), row(Some(20), Some(10), 0, None, None, Some("U"), Some("t"), None)];
        assert!(caps(&quiet).0.only_reads());
    }

    #[test]
    fn what_the_walk_cannot_read_may_touch_any_table() {
        // A name no object has, a body the server does not show, another database's object, a trigger, a CLR function.
        for rows in [
            vec![row(None, None, 0, None, Some(("missing", 0)), None, None, None)],
            vec![row(Some(10), None, 0, None, Some(("v", 0)), Some("V"), Some("v"), None)],
            vec![row(None, None, 0, Some("database"), Some(("other.dbo.t", 0)), None, None, None)],
            vec![row(Some(10), None, 2, None, Some(("t", 0)), Some("U"), Some("t"), None), row(Some(30), Some(10), 2, None, None, Some("TR"), Some("t_audit"), None)],
            vec![row(Some(10), None, 0, None, Some(("dbo.clr", 2)), Some("FS"), Some("clr"), None)],
        ] {
            assert!(caps(&rows).1, "{rows:?}");
        }
        let (c, unknown) = caps(&[row(None, None, 0, Some("server"), Some(("lnk.db.dbo.t", 0)), None, None, None)]);
        assert!(unknown && c.external);
        let (c, _) = caps(&[row(Some(10), None, 2, None, Some(("t", 0)), Some("U"), Some("t"), None), row(Some(30), Some(10), 2, None, None, Some("TR"), Some("t_audit"), None)]);
        assert!(c.ddl && c.transaction && c.session && c.external);
        // Another server's data in a body, or an extended procedure it executes, may reach this
        // database again: any table.
        for body in ["create function f() returns int as begin return (select count(*) from openquery(lnk, 'select 1 as a')) end", "create function f() returns int as begin exec master.dbo.xp_msver; return 1 end"] {
            let (c, unknown) = caps(&[row(Some(10), None, 0, None, Some(("dbo.f", 2)), Some("FN"), Some("f"), Some(body))]);
            assert!(c.external && unknown, "{body}");
        }
        // Code the engine does not read may reach past the database.
        assert!(caps(&[row(None, None, 0, Some("database"), Some(("other.dbo.t", 0)), None, None, None)]).0.external);
        // A catalog the session does not see whole, a walk cut off, a DDL trigger on DDL.
        let mut hidden = row(Some(10), None, 0, None, Some(("t", 0)), Some("U"), Some("t"), None);
        hidden[14] = json!(0);
        assert!(caps(&[hidden]).1);
        let mut deep = row(Some(10), None, 0, None, Some(("t", 0)), Some("U"), Some("t"), None);
        deep[13] = json!(16);
        assert!(caps(&[deep]).1);
        let mut triggered = row(Some(10), None, 0, None, Some(("t", 0)), Some("U"), Some("t"), None);
        triggered[15] = json!(1);
        assert!(!caps(std::slice::from_ref(&triggered)).1);
        let mut c = Capabilities::default();
        assert!(reached(&[triggered], true, &mut c) && c.ddl && c.transaction && c.session && c.external);
    }

    #[test]
    fn a_built_in_function_reads_nothing_and_a_made_table_is_written() {
        let (c, unknown) = caps(&[row(None, None, 0, None, Some(("string_split", 2)), None, None, None), row(None, None, 2, None, Some(("t2", 1)), None, None, None)]);
        assert_eq!((tables(&c), unknown), (vec![("dbo.t2".to_string(), Access::Write)], false));
        // A synonym names its object, and a function's tables are read whatever reached it.
        let (c, _) = caps(&[
            row(Some(10), None, 2, None, Some(("s", 0)), Some("SN"), Some("s"), None),
            row(Some(20), Some(10), 2, None, None, Some("U"), Some("t"), None),
            row(Some(40), None, 0, None, Some(("dbo.f", 2)), Some("FN"), Some("f"), Some("create function f() returns int as begin return 1 end")),
        ]);
        assert_eq!(tables(&c), vec![("dbo.t".to_string(), Access::Write)]);
    }

    #[test]
    fn a_name_is_qualified_as_the_catalog_holds_it() {
        assert_eq!(qualified("dbo", "users"), "dbo.users");
        assert_eq!(qualified("sales", "order lines"), "sales.[order lines]");
        assert_eq!(qualified("dbo", "a]b"), "dbo.[a]]b]");
        assert_eq!(qualified("dbo", "1st"), "dbo.[1st]");
    }
}
