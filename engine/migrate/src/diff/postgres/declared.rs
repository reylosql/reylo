//! The text `schema.sql` declared each object with. The server's rendering of an expression is not
//! always one its parser reads back to the same expression (a check that keeps a varchar column to a
//! list renders a cast to text and an array of varchar, which a new constraint stores as another
//! tree), so a plan that creates objects from the rendering can never reach the schema it read.
//! Postgres's own parser reads `schema.sql`, each object it declares is matched to the object the
//! reader read from the database `schema.sql` built, and the plan creates the object from its
//! declaration: the statement itself where one statement declares the object whole (a view, an
//! index, a function, a trigger, a policy, a domain, a rule), and the expression alone for a
//! column's default or generation and a table's check constraint, which the plan writes into
//! statements of its own. What is compared stays the server's rendering. An object the file
//! declares in a way this does not follow (renamed, or altered after it is declared, or under a
//! search_path of its own) keeps the server's rendering, which the shadow check still covers.

use super::{bare, parse_column, render_column, Builtin, AROUND, SEP};
use crate::diff::{Kind, Schema};
pub(super) use crate::sql::pg_object_name as object_name;
use syntax::postgres::protobuf::{self, node::Node as N, AlterDomainType as Ad, AlterTableType as At, ConstrType, ObjectType};
use syntax::postgres::Node;
use std::collections::{BTreeMap, BTreeSet};

/// An identifier as Postgres's `quote_ident` writes it: bare when it is lowercase and no keyword
/// but an unreserved one.
pub(crate) fn quote_ident(name: &str) -> String {
    let bare = name.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '$')
        && !syntax::postgres::scan_tokens(name).ok().and_then(|r| r.tokens.first().map(|t| t.keyword_kind)).is_some_and(|k| k > protobuf::KeywordKind::UnreservedKeyword as i32);
    if bare {
        name.to_string()
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

fn qualified(schema: &str, name: &str) -> String {
    format!("{}.{}", quote_ident(schema), quote_ident(name))
}

/// The strings of a list of name nodes (`schema.name`).
fn names(list: &[Node]) -> Vec<String> {
    list.iter().filter_map(|n| match &n.node {
        Some(N::String(s)) => Some(s.sval.clone()),
        _ => None,
    }).collect()
}

/// An expression as the parser's deparser writes it, which the parser reads back to the same tree.
fn expression(node: &Node) -> Option<String> {
    let target = Node { node: Some(N::ResTarget(Box::new(protobuf::ResTarget { val: Some(Box::new(node.clone())), ..Default::default() }))) };
    let select = Node { node: Some(N::SelectStmt(Box::new(protobuf::SelectStmt { target_list: vec![target], op: protobuf::SetOperation::SetopNone as i32, limit_option: protobuf::LimitOption::Default as i32, ..Default::default() }))) };
    select.deparse(syntax::postgres::DeparseOptions::default()).ok()?.strip_prefix("SELECT ").map(String::from)
}

/// Every node of a kind anywhere in a tree, as JSON, which every node of the parser's serializes to.
fn find(node: &impl serde::Serialize, kind: &str) -> Vec<serde_json::Value> {
    fn walk(v: &serde_json::Value, kind: &str, out: &mut Vec<serde_json::Value>) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    if k == kind {
                        out.push(v.clone());
                    }
                    walk(v, kind, out);
                }
            }
            serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, kind, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(v) = serde_json::to_value(node) {
        walk(&v, kind, &mut out);
    }
    out
}

/// What a name in a statement is of.
#[derive(Clone, Copy, PartialEq)]
enum Of {
    Relation,
    Type,
    Routine,
    Collation,
    OperatorClass,
}

/// A name a statement gives: what it's of, its parts, its schema among them where it's written, and
/// its place in the text, 0 where the tree gives none.
type Name = (Of, Vec<String>, usize);

/// Every name in a parsed statement, as JSON, but those that mean one of its WITH queries, `with`
/// being those in scope.
fn names_in(v: &serde_json::Value, with: &[String], out: &mut Vec<Name>) {
    let map = match v {
        serde_json::Value::Object(map) => map,
        serde_json::Value::Array(items) => return items.iter().for_each(|v| names_in(v, with, out)),
        _ => return,
    };
    let text = |v: &serde_json::Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
    let list = |v: &serde_json::Value| v.as_array().map(|l| l.iter().filter_map(|n| text(n.pointer("/node/String/sval")?)).collect::<Vec<_>>());
    let at = map.get("location").and_then(|l| l.as_u64()).unwrap_or(0) as usize;
    out.extend(map.get("funcname").and_then(list).map(|n| (Of::Routine, n, at)));
    if let Some(mut name) = map.get("names").filter(|_| map.contains_key("typmods")).and_then(list) {
        // `users.id%type` is the type of a table's column.
        let of = if map.get("pct_type") == Some(&true.into()) { Of::Relation } else { Of::Type };
        if of == Of::Relation {
            name.pop();
        }
        out.push((of, name, at));
    }
    for (key, of) in [("collname", Of::Collation), ("collation", Of::Collation), ("opclass", Of::OperatorClass)] {
        out.extend(map.get(key).and_then(list).map(|n| (of, n, 0)));
    }
    if let Some(name) = map.get("relname").and_then(text) {
        let schema = map.get("schemaname").and_then(text);
        if schema.is_some() || !with.contains(&name) {
            out.push((Of::Relation, schema.into_iter().chain([name]).collect(), at));
        }
    }
    // A WITH query sees those before it, or every one where they are recursive, and the statement
    // sees them all.
    let mut with = with.to_vec();
    if let Some(queries) = map.get("with_clause").and_then(|w| w["ctes"].as_array()) {
        let name = |q: &serde_json::Value| q.pointer("/node/CommonTableExpr/ctename").and_then(text).unwrap_or_default();
        let recursive = map["with_clause"]["recursive"] == true;
        if recursive {
            with.extend(queries.iter().map(name));
        }
        for q in queries {
            names_in(q, &with, out);
            if !recursive {
                with.push(name(q));
            }
        }
    }
    // What `for update of` names is a table of the FROM as it's known there, never with a schema.
    map.iter().filter(|(k, _)| !["with_clause", "locked_rels"].contains(&k.as_str())).for_each(|(_, v)| names_in(v, &with, out));
}

/// The strings a statement gives a function or casts to an object's id, each as the name it would be
/// with no schema, and whether it's surely one (`nextval('tickets')`, `'users'::regclass`): a function
/// may take any other for an object too (`pg_relation_size('users')`).
fn names_by_string(node: &impl serde::Serialize) -> Vec<(String, bool)> {
    let last = |names: &serde_json::Value| names.as_array().and_then(|l| l.last()?.pointer("/node/String/sval")?.as_str().map(String::from)).unwrap_or_default();
    let name = |arg: &serde_json::Value| arg.pointer("/node/AConst/val/Sval/sval")?.as_str().map(|s| if s.starts_with('"') { super::unquoted(s) } else { s.split('(').next().unwrap_or_default().trim().to_lowercase() }).filter(|s| !s.contains('.'));
    let casts = find(node, "TypeCast").into_iter().filter(|c| last(&c["type_name"]["names"]).starts_with("reg")).filter_map(|c| Some((name(&c["arg"])?, true)));
    let given = find(node, "FuncCall").into_iter().flat_map(|c| {
        let sure = ["nextval", "currval", "setval"].contains(&last(&c["funcname"]).as_str());
        c["args"].as_array().into_iter().flatten().filter_map(|arg| Some((name(arg)?, sure))).collect::<Vec<_>>()
    });
    casts.chain(given).collect()
}

/// What the body of the function `f` names, where the server keeps the body as text, so that it
/// records nothing of it: none of a body in another language, or one the server parses (`begin atomic`).
fn body_names(f: &protobuf::CreateFunctionStmt) -> Option<Vec<Name>> {
    // The language is a string, and the body a list of one.
    let option = |name: &str| {
        f.options.iter().find_map(|o| match &o.node {
            Some(N::DefElem(d)) if d.defname == name => d.arg.as_deref().and_then(|a| match &a.node {
                Some(N::List(l)) => names(&l.items).into_iter().next(),
                _ => names(std::slice::from_ref(a)).into_iter().next(),
            }),
            _ => None,
        })
    };
    if !option("language")?.eq_ignore_ascii_case("sql") {
        return None;
    }
    let mut out = Vec::new();
    names_in(&serde_json::to_value(&syntax::postgres::parse(&option("as")?, 0).ok()?.protobuf).ok()?, &[], &mut out);
    Some(out)
}

/// The columns an expression names, each once: the last field of each column reference.
fn columns_named(node: &Node) -> BTreeSet<String> {
    find(node, "ColumnRef").iter().filter_map(|r| r["fields"].as_array()?.last()?.pointer("/node/String/sval")?.as_str().map(String::from)).collect()
}

/// The names Postgres tries in turn for an unnamed object (`ChooseConstraintName`,
/// `ChooseRelationName`): the label, then the label numbered from 1.
fn candidates(name1: &str, name2: Option<&str>, label: &str) -> impl Iterator<Item = String> {
    let (name1, name2, label) = (name1.to_string(), name2.map(String::from), label.to_string());
    (0..100).map(move |pass| object_name(&name1, name2.as_deref(), &if pass == 0 { label.clone() } else { format!("{label}{pass}") }))
}

/// A type as `format_type` writes a function's argument (no modifier), for telling overloads apart.
fn type_text(t: &protobuf::TypeName, resolve: &dyn Fn(&[String], &str) -> Option<String>) -> String {
    let parts = names(&t.names);
    let base = match parts.as_slice() {
        [schema, name] if schema == "pg_catalog" => builtin(name).to_string(),
        [name] if builtin(name) != name.as_str() => builtin(name).to_string(),
        _ => resolve(&parts, "type").unwrap_or_else(|| parts.iter().map(|p| quote_ident(p)).collect::<Vec<_>>().join(".")),
    };
    format!("{base}{}", "[]".repeat(t.array_bounds.len()))
}

fn builtin(name: &str) -> &str {
    match name {
        "int4" => "integer",
        "int8" => "bigint",
        "int2" => "smallint",
        "float4" => "real",
        "float8" => "double precision",
        "bool" => "boolean",
        "varchar" => "character varying",
        "bpchar" => "character",
        "timestamp" => "timestamp without time zone",
        "timestamptz" => "timestamp with time zone",
        "time" => "time without time zone",
        "timetz" => "time with time zone",
        "varbit" => "bit varying",
        _ => name,
    }
}

/// The arguments of a function id (`function public.f(integer,text)`), as `regprocedure` lists them,
/// from what follows its opening parenthesis: a quoted name may hold one of its own.
fn id_arguments(rest: &str) -> Vec<String> {
    let inside = rest.strip_suffix(')').unwrap_or(rest);
    let (mut out, mut depth, mut quoted, mut at) = (Vec::new(), 0, false, 0);
    for (k, c) in inside.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                out.push(inside[at..k].to_string());
                at = k + 1;
            }
            _ => {}
        }
    }
    if !inside.is_empty() {
        out.push(inside[at..].to_string());
    }
    out
}

/// The statement's place in the file, its leading and trailing comments left out.
fn source(sql: &str, raw: &protobuf::RawStmt) -> Option<std::ops::Range<usize>> {
    let start = raw.stmt_location.max(0) as usize;
    let end = if raw.stmt_len == 0 { sql.len() } else { start + raw.stmt_len as usize };
    let tokens = syntax::postgres::scan_tokens(sql.get(start..end)?).ok()?.tokens;
    let code: Vec<&protobuf::ScanToken> = tokens.iter().filter(|t| t.token != protobuf::Token::SqlComment as i32 && t.token != protobuf::Token::CComment as i32).collect();
    let (first, last) = (code.first()?, code.last()?);
    Some(start + first.start as usize..start + last.end as usize)
}

/// The schemas a search_path names, in order, as the server reads its text: `$user` for the one named
/// after the role.
pub(super) fn path_names(path: &str) -> Vec<String> {
    path.split(',').map(str::trim).filter(|s| !s.is_empty() && *s != "\"\"").map(|s| s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).map_or_else(|| s.to_lowercase(), |s| s.replace("\"\"", "\""))).collect()
}

/// What `schema.sql` declares, keyed by the reader's object ids.
#[derive(Default, Debug)]
pub(super) struct Declared {
    /// Whole statements: the object's create.
    pub statements: BTreeMap<String, String>,
    /// Expressions: `default <column id>`, `generated <column id>`, `check <constraint id>`,
    /// `default <domain id>` and `check <domain id> <name>`.
    pub expressions: BTreeMap<String, String>,
    /// Constraint names explicitly given to a table's not nulls, including names that look
    /// like the result of an earlier table or column rename.
    pub not_nulls: BTreeSet<(String, String)>,
    /// Tables whose expressions are not followed: a column's type changed after its declaration,
    /// which casts what the server stores, or columns copied with `like`.
    pub untrusted: BTreeSet<String>,
    /// By its id, what the file made before an object that its statement needs and the server doesn't
    /// record it on: what a SQL function's body names, and the tables a table's foreign keys reference.
    pub needs: BTreeMap<String, BTreeSet<String>>,
}

/// The search_path a statement sets: the schemas it names, in order, there or not, or `base`, the
/// session's own, where it sets it back. None where it sets none.
pub(crate) fn path_set(statement: &N, base: &[String]) -> Option<Vec<String>> {
    match statement {
        N::VariableSetStmt(v) if v.name == "search_path" => Some(match protobuf::VariableSetKind::try_from(v.kind) {
            Ok(protobuf::VariableSetKind::VarSetValue) => v
                .args
                .iter()
                .filter_map(|a| match &a.node {
                    Some(N::AConst(protobuf::AConst { val: Some(protobuf::a_const::Val::Sval(s)), .. })) => Some(s.sval.clone()),
                    _ => None,
                })
                .collect(),
            _ => base.to_vec(),
        }),
        // pg_dump's `select pg_catalog.set_config('search_path', '', false)`.
        N::SelectStmt(s) => find(s.as_ref(), "FuncCall")
            .iter()
            .filter_map(|call| {
                let name = call["funcname"].as_array().and_then(|f| f.last()).and_then(|f| f.pointer("/node/String/sval")).and_then(|v| v.as_str());
                let args = call["args"].as_array().cloned().unwrap_or_default();
                let arg = |k: usize| args.get(k).and_then(|a| a.pointer("/node/AConst/val/Sval/sval")).and_then(|v| v.as_str()).map(String::from);
                (name == Some("set_config") && arg(0).as_deref() == Some("search_path")).then(|| path_names(&arg(1).unwrap_or_default()))
            })
            .next_back(),
        _ => None,
    }
}

struct Reader<'a> {
    schema: &'a Schema,
    /// The search_path in effect, the schemas that exist in it.
    path: Vec<String>,
    base: Vec<String>,
    out: Declared,
    /// Names the reader has given to unnamed objects.
    given: BTreeSet<String>,
    /// The tables, columns, views, domains and functions the file has made so far.
    made: BTreeSet<String>,
    /// pg_catalog's names, where the text is taken with each name's schema: none where as written.
    in_full: Option<&'a Builtin>,
}

impl Reader<'_> {
    /// Whether text declared now resolves its names as the plan's statements do: under the
    /// search_path the file started with, or under an empty one, where every name is qualified.
    fn trusted(&self) -> bool {
        self.path == self.base || self.path.is_empty()
    }

    fn exists(&self, id: &str) -> bool {
        self.schema.objects.contains_key(id)
    }

    /// The schema an unqualified object is created in: the first of the path.
    fn creation(&self, schema: &str) -> Option<String> {
        if schema.is_empty() {
            self.path.first().cloned()
        } else {
            Some(schema.to_string())
        }
    }

    /// The qualified name an existing object of one of `kinds` is found by.
    fn resolve(&self, parts: &[String], kinds: &[&str]) -> Option<String> {
        match parts {
            [schema, name] => Some(qualified(schema, name)),
            [name] => self.path.iter().map(|s| qualified(s, name)).find(|q| kinds.iter().any(|k| self.exists(&format!("{k} {q}")))).or_else(|| self.path.first().map(|s| qualified(s, name))),
            [_, schema, name] => Some(qualified(schema, name)),
            _ => None,
        }
    }

    /// The qualified name of an existing object of `kind` the path finds, if any.
    fn existing(&self, parts: &[String], kind: &str) -> Option<String> {
        match parts {
            [name] => self.path.iter().map(|s| qualified(s, name)).find(|q| self.exists(&format!("{kind} {q}"))),
            _ => self.resolve(parts, &[kind]),
        }
    }

    fn relation(&self, r: &protobuf::RangeVar) -> Option<(String, String)> {
        let parts: Vec<String> = [r.schemaname.clone(), r.relname.clone()].into_iter().filter(|s| !s.is_empty()).collect();
        let q = self.resolve(&parts, &["table", "view", "index", "sequence"])?;
        Some((q, r.relname.clone()))
    }

    /// `text`, which reads as `grammar`, as the plan writes it: as it is, or with the schema of each
    /// name in it the path finds. None where the text doesn't say which that is, or has no place for
    /// it that is known (`nextval('tickets')`, a collation), and the server's rendering does.
    fn written(&self, text: String, grammar: &str) -> Option<String> {
        use crate::sql::TokenKind::{Quoted, Word};
        let Some(builtin) = self.in_full else { return Some(text) };
        let parsed = syntax::postgres::parse(grammar, 0).ok()?.protobuf;
        let holds = |of: Of, name: &String, s: &String| {
            let q = qualified(s, name);
            let one_of = |kinds: &[&str]| kinds.iter().any(|k| self.exists(&format!("{k} {q}")));
            let begins = |id: String| self.schema.objects.range(id.clone()..).next().is_some_and(|(k, _)| k.starts_with(&id));
            match of {
                Of::Relation => one_of(&["table", "view", "sequence"]),
                Of::Type => one_of(&["type", "table", "view"]),
                Of::Routine => begins(format!("function {q}(")),
                Of::Collation => one_of(&["collation"]),
                Of::OperatorClass => begins(format!("operator class {q} using ")),
            }
        };
        if names_by_string(&parsed).iter().any(|(name, sure)| *sure || self.path.iter().any(|s| [Of::Relation, Of::Type, Of::Routine].into_iter().any(|of| holds(of, name, s)))) {
            return None;
        }
        let tokens = crate::sql::tokenize(&text, crate::Dialect::Postgres);
        let mut found = Vec::new();
        names_in(&serde_json::to_value(&parsed).ok()?, &[], &mut found);
        // Two names have their place in the tokens alone: a function or a domain it creates, which is
        // made in the first schema of the path, and a trigger's function.
        let after = |words: &[&str], skip: usize| tokens.iter().position(|t| words.contains(&t.upper().as_str())).and_then(|k| tokens.get(k + skip)).map(|t| t.start);
        let mut schemas: BTreeMap<usize, &String> = BTreeMap::new();
        for raw in &parsed.stmts {
            let made = match raw.stmt.as_deref().and_then(|n| n.node.as_ref()) {
                Some(N::CreateFunctionStmt(f)) => {
                    found.retain(|(of, _, at)| *of != Of::Routine || *at != 0);
                    after(&["FUNCTION", "PROCEDURE"], 1).filter(|_| f.funcname.len() == 1)
                }
                Some(N::CreateDomainStmt(d)) if d.domainname.len() == 1 => after(&["DOMAIN"], 1),
                Some(N::CreateTrigStmt(_)) => {
                    let called = tokens.iter().rposition(|t| t.upper() == "EXECUTE").and_then(|k| tokens.get(k + 2)).map(|t| t.start);
                    found.iter_mut().filter(|(of, _, at)| *of == Of::Routine && *at == 0).for_each(|n| n.2 = called.unwrap_or(0));
                    None
                }
                _ => None,
            };
            schemas.extend(made.zip(self.path.first()));
        }
        for (of, parts, at) in &found {
            let [name] = parts.as_slice() else { continue };
            // pg_catalog's type is the one a name means before any other schema's.
            if *of == Of::Type && builtin.types.contains(name) {
                continue;
            }
            let mut holding = self.path.iter().filter(|s| holds(*of, name, *s));
            let Some(schema) = holding.next() else { continue };
            // Where two schemas of the path have one of the name, or pg_catalog a function, which it
            // meant is the server's to say: a call's by its arguments, a table's by which was there.
            if *at == 0 || holding.next().is_some() || *of == Of::Routine && builtin.functions.contains(name) {
                return None;
            }
            let there = tokens.iter().find(|t| t.start == *at).is_some_and(|t| match t.kind {
                Word => t.text.to_lowercase() == *name,
                Quoted => super::unquoted(&t.text) == *name,
                _ => false,
            });
            if !there {
                return None;
            }
            schemas.insert(*at, schema);
        }
        let mut out = text;
        for (at, schema) in schemas.into_iter().rev() {
            out.insert_str(at, &format!("{}.", quote_ident(schema)));
        }
        Some(out)
    }

    /// Takes the statement `text`, with the text the grammar reads it as, as what makes `id`.
    fn statement(&mut self, id: String, text: Option<(String, String)>) {
        match text.filter(|_| self.trusted() && self.exists(&id)).and_then(|(text, grammar)| self.written(text, &grammar)) {
            Some(text) => self.out.statements.insert(id, text),
            None => self.out.statements.remove(&id),
        };
    }

    fn expression(&mut self, key: String, node: Option<&Node>) {
        let select = node.and_then(expression).filter(|_| self.trusted()).map(|text| format!("SELECT {text}"));
        match select.and_then(|sql| self.written(sql.clone(), &sql)?.strip_prefix("SELECT ").map(String::from)) {
            Some(text) => self.out.expressions.insert(key, text),
            None => self.out.expressions.remove(&key),
        };
    }

    /// The first name Postgres would give an unnamed object that the schema has.
    fn choose(&mut self, names: impl Iterator<Item = String>, id: impl Fn(&str) -> String, has: impl Fn(&str) -> bool) -> Option<String> {
        for name in names {
            let full = id(&name);
            if self.given.contains(&full) {
                continue;
            }
            if has(&full) {
                self.given.insert(full);
                return Some(name);
            }
            return None;
        }
        None
    }

    /// A check constraint of a table, named or named as Postgres names it.
    fn check(&mut self, table: &str, relname: &str, c: &protobuf::Constraint) {
        let Some(expr) = c.raw_expr.as_deref() else { return };
        let name = if c.conname.is_empty() {
            let named = columns_named(expr);
            let column = if named.len() == 1 { named.iter().next().cloned() } else { None };
            let schema = self.schema;
            let id = |n: &str| format!("constraint {table}.{}", quote_ident(n));
            match self.choose(candidates(relname, column.as_deref(), "check"), id, |full| schema.objects.get(full).is_some_and(|o| o.def.starts_with("CHECK ("))) {
                Some(name) => name,
                None => return,
            }
        } else {
            c.conname.clone()
        };
        let id = format!("constraint {table}.{}", quote_ident(&name));
        self.given.insert(id.clone());
        self.expression(format!("check {id}"), Some(expr));
    }

    fn constraint(&mut self, table: &str, relname: &str, c: &protobuf::Constraint) {
        match ConstrType::try_from(c.contype) {
            Ok(ConstrType::ConstrCheck) => self.check(table, relname, c),
            Ok(ConstrType::ConstrNotnull) if !c.conname.is_empty() => {
                self.out.not_nulls.insert((format!("table {table}"), c.conname.clone()));
            }
            _ => {}
        }
    }

    fn column(&mut self, table: &str, relname: &str, def: &protobuf::ColumnDef) {
        let column = format!("column {table}.{}", quote_ident(&def.colname));
        self.made.insert(column.clone());
        for c in &def.constraints {
            let Some(N::Constraint(c)) = &c.node else { continue };
            match ConstrType::try_from(c.contype) {
                Ok(ConstrType::ConstrDefault) => self.expression(format!("default {column}"), c.raw_expr.as_deref()),
                Ok(ConstrType::ConstrGenerated) => self.expression(format!("generated {column}"), c.raw_expr.as_deref()),
                _ => self.constraint(table, relname, c),
            }
        }
    }

    /// Forgets what is declared of a table: its columns' and constraints' expressions.
    fn forget_table(&mut self, table: &str) {
        self.out.not_nulls.retain(|(owner, _)| owner.strip_prefix("table ") != Some(table));
        let column = format!(" column {table}.");
        let constraint = format!(" constraint {table}.");
        self.out.expressions.retain(|k, _| !k.contains(&column) && !k.contains(&constraint));
        for kind in ["view", "index", "table"] {
            self.out.statements.remove(&format!("{kind} {table}"));
        }
        let owned = |k: &String| k.split_once(' ').is_some_and(|(_, rest)| rest.strip_prefix(table).is_some_and(|r| r.starts_with('.')));
        self.out.statements.retain(|k, _| !(k.starts_with("trigger ") || k.starts_with("policy ") || k.starts_with("rule ")) || !owned(k));
    }

    fn move_not_nulls(&mut self, old: &str, new: String) {
        let old = format!("table {old}");
        let names: Vec<_> = self.out.not_nulls.iter().filter(|(t, _)| t == &old).map(|(_, n)| n.clone()).collect();
        self.out.not_nulls.retain(|(t, _)| t != &old);
        self.out.not_nulls.extend(names.into_iter().map(|n| (format!("table {new}"), n)));
    }

    /// What the body of `f` names among what the file has made so far, where it runs: the server read
    /// the body as it ran the file, so what it needs is there by then, and what the file makes later
    /// isn't what it names. Every overload of a name counts, since which one a call takes is the
    /// server's to say.
    fn body_needs(&self, f: &protobuf::CreateFunctionStmt) -> BTreeSet<String> {
        let Some(named) = body_names(f) else { return BTreeSet::new() };
        let own = f.options.iter().find_map(|o| match &o.node {
            Some(N::DefElem(d)) if d.defname == "set" => path_set(d.arg.as_deref()?.node.as_ref()?, &self.base),
            _ => None,
        });
        let path = own.as_ref().unwrap_or(&self.path);
        let found = |parts: &[String]| -> Vec<String> {
            match parts {
                [name] => path.iter().map(|s| qualified(s, name)).collect(),
                [.., schema, name] => vec![qualified(schema, name)],
                [] => vec![],
            }
        };
        let under = |prefix: String| self.made.range(prefix.clone()..).take_while(move |id| id.starts_with(&prefix)).cloned();
        let mut out = BTreeSet::new();
        for (of, q) in named.iter().flat_map(|(of, parts, _)| found(parts).into_iter().map(move |q| (*of, q))) {
            match of {
                Of::Routine => out.extend(under(format!("function {q}("))),
                Of::Relation => {
                    out.extend(["table", "view"].map(|kind| format!("{kind} {q}")).into_iter().filter(|id| self.made.contains(id)));
                    out.extend(under(format!("column {q}.")));
                }
                Of::Type => out.extend([format!("type {q}")].into_iter().filter(|id| self.made.contains(id))),
                Of::Collation | Of::OperatorClass => {}
            }
        }
        out
    }

    fn function(&mut self, f: &protobuf::CreateFunctionStmt, text: Option<(String, String)>) {
        let (parts, parameters) = (&names(&f.funcname), &f.parameters);
        let Some(schema) = (if parts.len() >= 2 { Some(parts[parts.len() - 2].clone()) } else { self.creation("") }) else { return };
        let name = parts.last().cloned().unwrap_or_default();
        let prefix = format!("function {}(", qualified(&schema, &name));
        let inputs: Vec<&protobuf::FunctionParameter> = parameters
            .iter()
            .filter_map(|p| match &p.node {
                Some(N::FunctionParameter(p)) => Some(p.as_ref()),
                _ => None,
            })
            .filter(|p| !matches!(protobuf::FunctionParameterMode::try_from(p.mode), Ok(protobuf::FunctionParameterMode::FuncParamOut | protobuf::FunctionParameterMode::FuncParamTable)))
            .collect();
        let arguments = |id: &str| id_arguments(id.strip_prefix(&prefix).unwrap_or_default());
        let same: Vec<&String> = self.schema.objects.keys().filter(|id| id.starts_with(&prefix) && arguments(id).len() == inputs.len()).collect();
        let id = if same.len() == 1 {
            Some(same[0].clone())
        } else {
            let resolve = |parts: &[String], kind: &str| self.existing(parts, kind);
            let wanted: Vec<String> = inputs.iter().map(|p| p.arg_type.as_ref().map(|t| type_text(t, &resolve)).unwrap_or_default()).collect();
            let matching: Vec<&&String> = same.iter().filter(|id| arguments(id) == wanted).collect();
            (matching.len() == 1).then(|| matching[0].to_string())
        };
        if let Some(id) = id {
            let mut needs = self.body_needs(f);
            needs.remove(&id);
            self.out.needs.insert(id.clone(), needs);
            self.made.insert(id.clone());
            self.statement(id, text);
        } else {
            // An overload this cannot tell apart: none of the name keeps a declaration, and any of
            // them may be the one made.
            self.made.extend(self.schema.objects.keys().filter(|k| k.starts_with(&prefix)).cloned());
            self.out.statements.retain(|k, _| !k.starts_with(&prefix));
        }
    }

    /// The name Postgres gives an unnamed index (`ChooseIndexName`): the table's name, its
    /// columns' (`expr` for an expression), and `idx`.
    fn index_name(&mut self, table: &str, schema: &str, relname: &str, params: &[Node]) -> Option<String> {
        let mut columns: Vec<String> = Vec::new();
        for e in params {
            let Some(N::IndexElem(e)) = &e.node else { continue };
            let base = if !e.indexcolname.is_empty() {
                e.indexcolname.clone()
            } else if !e.name.is_empty() {
                e.name.clone()
            } else {
                "expr".to_string()
            };
            let mut name = base.clone();
            let mut n = 1;
            while columns.contains(&name) {
                name = format!("{base}{n}");
                n += 1;
            }
            columns.push(name);
        }
        let mut addition = String::new();
        for c in &columns {
            if !addition.is_empty() {
                addition.push('_');
            }
            addition.push_str(c);
            if addition.len() >= 64 {
                break;
            }
        }
        let objects = self.schema;
        let owners = [format!("table {table}"), format!("view {table}")];
        let id = |n: &str| format!("index {schema}.{}", quote_ident(n));
        let has = |full: &str| objects.objects.get(full).is_some_and(|o| o.owner.as_ref().is_some_and(|w| owners.contains(w)));
        self.choose(candidates(relname, Some(&addition), "idx"), id, has)
    }

    fn domain_check(&mut self, domain: &str, bare: &str, c: &protobuf::Constraint) {
        let name = if c.conname.is_empty() {
            let schema = self.schema;
            let id = |n: &str| format!("check {domain} {}", quote_ident(n));
            let has = |full: &str| {
                let (_, name) = full.rsplit_once(' ').unwrap_or_default();
                schema.objects.get(domain).is_some_and(|o| o.extra.iter().any(|l| l.starts_with(&format!("check {name} "))))
            };
            match self.choose(candidates(bare, None, "check"), id, has) {
                Some(name) => name,
                None => return,
            }
        } else {
            c.conname.clone()
        };
        let key = format!("check {domain} {}", quote_ident(&name));
        self.given.insert(key.clone());
        self.expression(key, c.raw_expr.as_deref());
    }

    fn read(&mut self, sql: &str, grammar: &str, raw: &protobuf::RawStmt) {
        let Some(node) = raw.stmt.as_deref().and_then(|n| n.node.as_ref()) else { return };
        let text = || source(sql, raw).and_then(|at| Some((sql.get(at.clone())?.to_string(), grammar.get(at)?.to_string())));
        if let Some(path) = path_set(node, &self.base) {
            self.path = path;
            self.keep_existing();
            return;
        }
        match node {
            N::CreateStmt(c) => {
                let Some(r) = &c.relation else { return };
                if r.relpersistence == "t" || c.partbound.is_some() {
                    return;
                }
                let Some(schema) = self.creation(&r.schemaname) else { return };
                let table = qualified(&schema, &r.relname);
                self.forget_table(&table);
                self.made.insert(format!("table {table}"));
                self.out.untrusted.remove(&format!("table {table}"));
                if c.of_typename.is_some() || c.table_elts.iter().any(|e| matches!(e.node, Some(N::TableLikeClause(_)))) {
                    self.out.untrusted.insert(format!("table {table}"));
                }
                for e in &c.table_elts {
                    match &e.node {
                        Some(N::ColumnDef(d)) => self.column(&table, &r.relname, d),
                        Some(N::Constraint(k)) => self.constraint(&table, &r.relname, k),
                        _ => {}
                    }
                }
                let referenced: Vec<String> = find(c, "pktable")
                    .iter()
                    .filter_map(|r| {
                        let parts: Vec<String> = ["schemaname", "relname"].iter().filter_map(|k| r[*k].as_str().filter(|s| !s.is_empty()).map(String::from)).collect();
                        self.existing(&parts, "table").map(|q| format!("table {q}"))
                    })
                    .filter(|id| self.made.contains(id) && *id != format!("table {table}"))
                    .collect();
                self.out.needs.insert(format!("table {table}"), referenced.into_iter().collect());
            }
            N::AlterTableStmt(a) => {
                let Some((table, relname)) = a.relation.as_ref().and_then(|r| self.relation(r)) else { return };
                if a.objtype != ObjectType::ObjectTable as i32 {
                    self.forget_table(&table);
                    return;
                }
                for cmd in &a.cmds {
                    let Some(N::AlterTableCmd(cmd)) = &cmd.node else { continue };
                    let column = format!("column {table}.{}", quote_ident(&cmd.name));
                    let def = cmd.def.as_deref();
                    match At::try_from(cmd.subtype) {
                        Ok(At::AtAddColumn) => {
                            if let Some(N::ColumnDef(d)) = def.and_then(|d| d.node.as_ref()) {
                                self.column(&table, &relname, d);
                            }
                        }
                        Ok(At::AtColumnDefault) => {
                            // Set on a table and the tables that inherit it (no `only`), it reaches
                            // their columns of the name too, over the text they declared.
                            if a.relation.as_ref().is_some_and(|r| r.inh) {
                                let suffix = format!(".{}", quote_ident(&cmd.name));
                                self.out.expressions.retain(|k, _| !(k.starts_with("default column ") && k.ends_with(&suffix) && *k != format!("default {column}")));
                            }
                            self.expression(format!("default {column}"), def)
                        }
                        Ok(At::AtSetExpression) => self.expression(format!("generated {column}"), def),
                        Ok(At::AtDropExpression) => self.expression(format!("generated {column}"), None),
                        Ok(At::AtAddConstraint) => {
                            if let Some(N::Constraint(k)) = def.and_then(|d| d.node.as_ref()) {
                                self.constraint(&table, &relname, k);
                            }
                        }
                        Ok(At::AtDropConstraint) => {
                            self.out.not_nulls.remove(&(format!("table {table}"), cmd.name.clone()));
                            self.expression(format!("check constraint {table}.{}", quote_ident(&cmd.name)), None);
                        }
                        Ok(At::AtDropColumn) => {
                            self.expression(format!("default {column}"), None);
                            self.expression(format!("generated {column}"), None);
                        }
                        Ok(At::AtAlterColumnType) => {
                            self.out.untrusted.insert(format!("table {table}"));
                        }
                        _ => {}
                    }
                }
            }
            N::IndexStmt(i) => {
                let Some((table, relname)) = i.relation.as_ref().and_then(|r| self.relation(r)) else { return };
                let schema = super::split_last(&table).0.to_string();
                let name = if i.idxname.is_empty() {
                    let Some(name) = self.index_name(&table, &schema, &relname, &i.index_params) else { return };
                    name
                } else {
                    i.idxname.clone()
                };
                let id = format!("index {schema}.{}", quote_ident(&name));
                self.given.insert(id.clone());
                // Written as declared, unless it has no name to write or builds concurrently,
                // which no transaction may: then as the parser writes it, named and built at once.
                let text = if i.idxname.is_empty() || i.concurrent {
                    let mut named = i.as_ref().clone();
                    named.idxname = name;
                    named.concurrent = false;
                    Node { node: Some(N::IndexStmt(Box::new(named))) }.deparse(syntax::postgres::DeparseOptions::default()).ok().map(|sql| (sql.clone(), sql))
                } else {
                    text()
                };
                self.statement(id, text);
            }
            N::ViewStmt(v) => {
                let Some(r) = &v.view else { return };
                let Some(schema) = self.creation(&r.schemaname) else { return };
                // A `*` is expanded when the view is made, to the columns its tables have then.
                let starred = !find(v.as_ref(), "AStar").is_empty();
                let view = format!("view {}", qualified(&schema, &r.relname));
                self.made.insert(view.clone());
                self.statement(view, if starred { None } else { text() });
            }
            N::CreateTableAsStmt(c) if c.objtype == ObjectType::ObjectMatview as i32 => {
                let Some(r) = c.into.as_ref().and_then(|i| i.rel.as_ref()) else { return };
                let Some(schema) = self.creation(&r.schemaname) else { return };
                let starred = !find(c.as_ref(), "AStar").is_empty();
                self.statement(format!("view {}", qualified(&schema, &r.relname)), if starred { None } else { text() });
            }
            N::CreateFunctionStmt(f) => self.function(f, text()),
            N::AlterFunctionStmt(f) => {
                let parts = f.func.as_ref().map(|f| names(&f.objname)).unwrap_or_default();
                if let Some(q) = self.resolve(&parts, &["function"]) {
                    self.out.statements.retain(|k, _| !k.starts_with(&format!("function {q}(")));
                }
            }
            N::CreateTrigStmt(t) => {
                let Some((table, _)) = t.relation.as_ref().and_then(|r| self.relation(r)) else { return };
                self.statement(format!("trigger {table}.{}", quote_ident(&t.trigname)), text());
            }
            N::CreatePolicyStmt(p) => {
                let Some((table, _)) = p.table.as_ref().and_then(|r| self.relation(r)) else { return };
                self.statement(format!("policy {table}.{}", quote_ident(&p.policy_name)), text());
            }
            N::AlterPolicyStmt(p) => {
                let Some((table, _)) = p.table.as_ref().and_then(|r| self.relation(r)) else { return };
                self.statement(format!("policy {table}.{}", quote_ident(&p.policy_name)), None);
            }
            N::RuleStmt(r) => {
                let Some((table, _)) = r.relation.as_ref().and_then(|v| self.relation(v)) else { return };
                self.statement(format!("rule {table}.{}", quote_ident(&r.rulename)), text());
            }
            N::CreatePublicationStmt(p) => self.statement(format!("publication {}", quote_ident(&p.pubname)), text()),
            N::AlterPublicationStmt(p) => self.statement(format!("publication {}", quote_ident(&p.pubname)), None),
            N::CreateDomainStmt(d) => {
                let parts = names(&d.domainname);
                let Some(bare) = parts.last().cloned() else { return };
                let Some(schema) = (if parts.len() >= 2 { Some(parts[parts.len() - 2].clone()) } else { self.creation("") }) else { return };
                let domain = format!("type {}", qualified(&schema, &bare));
                self.out.expressions.retain(|k, _| !k.starts_with(&format!("check {domain} ")) && *k != format!("default {domain}"));
                self.made.insert(domain.clone());
                self.statement(domain.clone(), text());
                for c in &d.constraints {
                    let Some(N::Constraint(c)) = &c.node else { continue };
                    match ConstrType::try_from(c.contype) {
                        Ok(ConstrType::ConstrDefault) => self.expression(format!("default {domain}"), c.raw_expr.as_deref()),
                        Ok(ConstrType::ConstrCheck) => self.domain_check(&domain, &bare, c),
                        _ => {}
                    }
                }
            }
            N::AlterDomainStmt(d) => {
                let parts = names(&d.type_name);
                let Some(q) = self.resolve(&parts, &["type"]) else { return };
                let domain = format!("type {q}");
                let bare = parts.last().cloned().unwrap_or_default();
                // The domain's statement no longer declares it whole.
                self.out.statements.remove(&domain);
                let def = d.def.as_deref();
                match d.subtype() {
                    Ad::AdAlterDefault => self.expression(format!("default {domain}"), def),
                    Ad::AdAddConstraint => {
                        if let Some(N::Constraint(c)) = def.and_then(|d| d.node.as_ref()) {
                            if c.contype == ConstrType::ConstrCheck as i32 {
                                self.domain_check(&domain, &bare, c);
                            }
                        }
                    }
                    Ad::AdDropConstraint => self.expression(format!("check {domain} {}", quote_ident(&d.name)), None),
                    _ => {}
                }
            }
            N::DropStmt(d) => {
                for o in &d.objects {
                    let parts = match &o.node {
                        Some(N::List(l)) => names(&l.items),
                        Some(N::TypeName(t)) => names(&t.names),
                        Some(N::ObjectWithArgs(f)) => names(&f.objname),
                        Some(N::String(s)) => vec![s.sval.clone()],
                        _ => continue,
                    };
                    match ObjectType::try_from(d.remove_type) {
                        Ok(ObjectType::ObjectTable | ObjectType::ObjectView | ObjectType::ObjectMatview | ObjectType::ObjectIndex | ObjectType::ObjectForeignTable) => {
                            if let Some(q) = self.resolve(&parts, &["table", "view", "index"]) {
                                self.forget_table(&q);
                            }
                        }
                        Ok(ObjectType::ObjectFunction | ObjectType::ObjectProcedure | ObjectType::ObjectRoutine) => {
                            if let Some(q) = self.resolve(&parts, &["function"]) {
                                self.out.statements.retain(|k, _| !k.starts_with(&format!("function {q}(")));
                            }
                        }
                        Ok(ObjectType::ObjectDomain | ObjectType::ObjectType) => {
                            if let Some(q) = self.resolve(&parts, &["type"]) {
                                self.out.statements.remove(&format!("type {q}"));
                            }
                        }
                        Ok(ObjectType::ObjectTrigger | ObjectType::ObjectPolicy | ObjectType::ObjectRule) => {
                            let Some((name, table)) = parts.split_last() else { continue };
                            let Some(q) = self.resolve(table, &["table", "view"]) else { continue };
                            for kind in ["trigger", "policy", "rule"] {
                                self.out.statements.remove(&format!("{kind} {q}.{}", quote_ident(name)));
                            }
                        }
                        _ => {}
                    }
                }
            }
            // A rename, or a move to another schema, leaves the text declared before it naming
            // what is no longer there: only what is declared after it is followed.
            N::RenameStmt(_) | N::AlterObjectSchemaStmt(_) => {
                // A constraint name is an identifier, not expression text: it survives a move.
                match node {
                    N::RenameStmt(r) => {
                        if let Some((table, _)) = r.relation.as_ref().and_then(|t| self.relation(t)) {
                            if r.rename_type == ObjectType::ObjectTabconstraint as i32 {
                                self.out.not_nulls.remove(&(format!("table {table}"), r.subname.clone()));
                                self.out.not_nulls.insert((format!("table {table}"), r.newname.clone()));
                            } else if r.rename_type == ObjectType::ObjectTable as i32 {
                                self.move_not_nulls(&table, format!("{}.{}", super::split_last(&table).0, quote_ident(&r.newname)));
                            }
                        }
                    }
                    N::AlterObjectSchemaStmt(o) if o.object_type == ObjectType::ObjectTable as i32 => {
                        if let Some((table, name)) = o.relation.as_ref().and_then(|t| self.relation(t)) {
                            self.move_not_nulls(&table, qualified(&o.newschema, &name));
                        }
                    }
                    _ => {}
                }
                self.out.statements.clear();
                self.out.expressions.clear();
            }
            _ => {}
        }
    }

    /// The path as the server searches it: only the schemas that exist.
    fn keep_existing(&mut self) {
        let schema = self.schema;
        self.path.retain(|s| schema.objects.contains_key(&format!("schema {}", quote_ident(s))));
    }
}

/// What `sql` declares of `schema`, under the search_path `base` (the schemas that exist in it).
/// `grammar` is the same text as Postgres's parser reads it, each statement at its place in `sql`.
/// With `in_full`, pg_catalog's names, the text is taken with each other name's schema.
pub(super) fn read(schema: &Schema, sql: &str, grammar: &str, base: &[String], in_full: Option<&Builtin>) -> Declared {
    let mut reader = Reader { schema, path: base.to_vec(), base: base.to_vec(), out: Declared::default(), given: BTreeSet::new(), made: BTreeSet::new(), in_full };
    reader.keep_existing();
    reader.base = reader.path.clone();
    // The tree is read and dropped a level at a time.
    syntax::postgres::on_deep_stack(|| {
        if let Ok(parsed) = syntax::postgres::parse(grammar, 0) {
            for raw in &parsed.protobuf.stmts {
                reader.read(sql, grammar, raw);
            }
        }
    });
    reader.out
}

/// The index of the parenthesis that closes the one at `open`, past quoted text.
/// A default as a column's definition writes it: an expression the definition can't take as it
/// stands (`now() at time zone 'utc'`, `not a`, `x is null`) in parentheses, which `set default`
/// needs none of. A column's default is the grammar's narrower expression, with no word operator
/// at its top level.
pub(super) fn column_default(text: &str) -> String {
    use crate::sql::TokenKind::{Symbol, Word};
    const WORDS: [&str; 15] = ["and", "or", "not", "is", "isnull", "notnull", "like", "ilike", "similar", "between", "in", "at", "collate", "overlaps", "escape"];
    let mut depth = 0i32;
    for t in crate::sql::tokenize(text, crate::Dialect::Postgres) {
        match (t.kind, t.text.as_str()) {
            (Symbol, "(" | "[") => depth += 1,
            (Symbol, ")" | "]") => depth -= 1,
            (Word, w) if depth == 0 && WORDS.contains(&w.to_ascii_lowercase().as_str()) => return format!("({text})"),
            _ => {}
        }
    }
    text.to_string()
}

pub(super) fn closing(text: &str, open: usize) -> Option<usize> {
    let (mut depth, mut quote) = (0, None);
    for (k, c) in text.char_indices().skip_while(|(k, _)| *k < open) {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// Rewrites the create statements of `schema`'s objects from what `declared` holds.
pub(super) fn apply(schema: &mut Schema, declared: &Declared) {
    for (id, text) in &declared.statements {
        if let Some(o) = schema.objects.get_mut(id) {
            if let Some(first) = o.create.first_mut() {
                *first = text.clone();
                schema.verbatim.insert(text.clone());
            }
        }
    }
    // Column definitions and check constraints, then the tables that write them inline.
    let mut inline: Vec<(String, String, String)> = Vec::new();
    let mut later = Vec::new();
    for o in schema.objects.values_mut() {
        let Some(owner) = o.owner.clone() else { continue };
        if !owner.starts_with("table ") {
            continue;
        }
        let trusted = !declared.untrusted.contains(&owner);
        match o.kind {
            Some(Kind::Column) => {
                // As the column's statements write it: an unvalidated not null is the table's to say.
                let old = bare(&o.def).trim_end_matches(" not valid").to_string();
                let mut c = parse_column(&old);
                let mut extra = Vec::new();
                let name = crate::sql::last_written(&o.id);
                let requested = super::not_null_name(o).filter(|n| {
                    super::made_not_null(n) && declared.not_nulls.contains(&(owner.clone(), super::unquoted(n)))
                });
                if let Some(nn) = &requested {
                    extra.push(super::REQUESTED_NOT_NULL.to_string());
                    if bare(&o.def).ends_with(" not valid") {
                        let table = owner.trim_start_matches("table ");
                        let was = format!("alter table {table} add not null {name} not valid");
                        let now = format!("alter table {table} add constraint {nn} not null {name} not valid");
                        if let Some(sql) = o.create.iter_mut().find(|s| **s == was) {
                            *sql = now.clone();
                        }
                        later.push((owner.clone(), was, now));
                    }
                }
                if let (true, Some(_), Some(text)) = (trusted, &c.default, declared.expressions.get(&format!("default {}", o.id))) {
                    c.default = Some(column_default(text));
                    extra.push(format!("default {text}"));
                }
                if let (true, Some(g), Some(text)) = (trusted, c.generated.clone(), declared.expressions.get(&format!("generated {}", o.id))) {
                    let kind = g.rsplit(' ').next().unwrap_or("stored");
                    c.generated = Some(format!("generated always as ({text}) {kind}"));
                    extra.push(format!("generated {text}"));
                }
                if extra.is_empty() {
                    continue;
                }
                let def = super::name_not_null(render_column(&c), requested.as_deref());
                let (old, def) = if let Some(seq) = super::identity_sequence(o) {
                    (super::named_identity(&old, &seq), super::named_identity(&def, &seq))
                } else if o.extra.iter().any(|s| s == super::TYPED) {
                    let options = |text: &str| format!("with options {}", text.strip_prefix(&c.ty).unwrap_or(text).trim());
                    (options(&old), options(&def))
                } else {
                    (old, def)
                };
                if let Some(first) = o.create.first_mut() {
                    if let Some(head) = first.strip_suffix(old.as_str()) {
                        *first = format!("{head}{def}");
                    }
                }
                inline.push((owner, format!("{name} {old}"), format!("{name} {def}")));
                o.extra.extend(extra);
            }
            Some(Kind::Constraint) if trusted => {
                let Some(text) = declared.expressions.get(&format!("check {}", o.id)) else { continue };
                let old = bare(&o.def).to_string();
                let Some(close) = old.strip_prefix("CHECK ").and_then(|_| closing(&old, 6)) else { continue };
                let def = format!("CHECK ({text}){}", &old[close + 1..]);
                let name = o.id.rsplit('.').next().unwrap_or_default().to_string();
                if let Some(first) = o.create.first_mut() {
                    if let Some(head) = first.strip_suffix(old.as_str()) {
                        *first = format!("{head}{def}");
                    }
                }
                if o.inline {
                    inline.push((owner, format!("constraint {name} {old}"), format!("constraint {name} {def}")));
                }
            }
            _ => {}
        }
    }
    for (table, old, new) in later {
        if let Some(sql) = schema.objects.get_mut(&table).and_then(|o| o.create.iter_mut().find(|s| **s == old)) {
            *sql = new;
        }
    }
    for (table, old, new) in inline {
        let Some(t) = schema.objects.get_mut(&table) else { continue };
        if let Some(first) = t.create.first_mut() {
            for end in [",", "\n"] {
                let from = format!("\n  {old}{end}");
                if first.contains(&from) {
                    *first = first.replacen(&from, &format!("\n  {new}{end}"), 1);
                    break;
                }
            }
        }
    }
    // The statements a column's or an enum's change makes again, as now written.
    let creates: BTreeMap<String, String> = schema.objects.values().map(|o| (o.id.clone(), o.create.join("; "))).collect();
    for o in schema.objects.values_mut() {
        for line in o.extra.iter_mut().filter(|l| l.starts_with(AROUND)) {
            let mut parts: Vec<String> = line.splitn(4, SEP).map(String::from).collect();
            if let (Some(id), Some(create)) = (parts.first().and_then(|p| p.strip_prefix(AROUND)), parts.get(3)) {
                if let Some(now) = creates.get(id).filter(|c| *c != create) {
                    parts[3] = now.clone();
                    *line = parts.join(SEP);
                }
            }
        }
    }
    // A domain's default and checks, which its alterer writes.
    for o in schema.objects.values_mut().filter(|o| o.kind == Some(Kind::Type) && o.def.starts_with("domain ")) {
        if let Some(text) = declared.expressions.get(&format!("default {}", o.id)) {
            o.extra.push(format!("declared default {text}"));
        }
        let prefix = format!("check {} ", o.id);
        for (key, text) in declared.expressions.range(prefix.clone()..) {
            let Some(name) = key.strip_prefix(&prefix) else { break };
            o.extra.push(format!("declared check {name} {text}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_column_default_is_parenthesized_where_its_definition_needs_it() {
        assert_eq!(column_default("now() AT TIME ZONE 'utc'"), "(now() AT TIME ZONE 'utc')");
        assert_eq!(column_default("NOT (a IS DISTINCT FROM b)"), "(NOT (a IS DISTINCT FROM b))");
        assert_eq!(column_default("coalesce(a is null, false)"), "coalesce(a is null, false)");
        assert_eq!(column_default("'x'::text"), "'x'::text");
        assert_eq!(column_default("nextval('s'::regclass)"), "nextval('s'::regclass)");
    }

    #[test]
    fn names_as_postgres_names_them() {
        assert_eq!(quote_ident("users"), "users");
        assert_eq!(quote_ident("user"), "\"user\"");
        assert_eq!(quote_ident("Users"), "\"Users\"");
        assert_eq!(quote_ident("name"), "name");
        assert_eq!(object_name("accounts", Some("tier"), "check"), "accounts_tier_check");
        let long = "a".repeat(60);
        assert_eq!(object_name(&long, Some("column"), "check").len(), 63);
    }

    #[test]
    fn deparses_an_expression_as_declared() {
        let parsed = syntax::postgres::parse("create table t (tier varchar(10) check (tier in ('free', 'pro')))", 0).unwrap();
        let checks = find(&parsed.protobuf, "Constraint");
        assert_eq!(checks.len(), 1);
        let N::CreateStmt(c) = parsed.protobuf.stmts[0].stmt.as_ref().unwrap().node.as_ref().unwrap() else { panic!() };
        let Some(N::ColumnDef(d)) = &c.table_elts[0].node else { panic!() };
        let Some(N::Constraint(k)) = &d.constraints[0].node else { panic!() };
        assert_eq!(expression(k.raw_expr.as_deref().unwrap()).unwrap(), "tier IN ('free', 'pro')");
        assert_eq!(columns_named(k.raw_expr.as_deref().unwrap()).into_iter().collect::<Vec<_>>(), ["tier"]);
    }

    #[test]
    fn matches_declarations_to_the_objects_they_made() {
        let mut schema = Schema::default();
        let add = |schema: &mut Schema, id: &str, def: &str, owner: Option<&str>| schema.add(crate::diff::Object { id: id.into(), def: def.into(), owner: owner.map(String::from), create: vec!["rendered".into()], ..Default::default() });
        add(&mut schema, "schema public", "", None);
        add(&mut schema, "schema other", "", None);
        add(&mut schema, "table public.t", "", None);
        add(&mut schema, "constraint public.t.t_x_check", "CHECK ((x > 0))", Some("table public.t"));
        add(&mut schema, "constraint public.t.t_x_check1", "CHECK ((x < 9))", Some("table public.t"));
        add(&mut schema, "index public.t_x_idx", "", Some("table public.t"));
        add(&mut schema, "function public.f(integer)", "", None);
        add(&mut schema, "function public.f(text)", "", None);
        add(&mut schema, "view public.v", "", None);
        add(&mut schema, "view other.w", "", None);
        let sql = "create table t (x integer check (x > 0), check (x < 9));
            create index on t (x);
            create function f(a int) returns int language sql as 'select a';
            create function f(a text) returns int language sql as 'select 1';
            create view v as select x from t;
            set search_path = other, public;
            create view w as select x from t;";
        let d = read(&schema, sql, sql, &["public".to_string()], None);
        assert_eq!(d.expressions.get("check constraint public.t.t_x_check").map(String::as_str), Some("x > 0"));
        assert_eq!(d.expressions.get("check constraint public.t.t_x_check1").map(String::as_str), Some("x < 9"));
        assert_eq!(d.statements.get("index public.t_x_idx").map(String::as_str), Some("CREATE INDEX t_x_idx ON t USING btree (x)"));
        assert!(d.statements["function public.f(integer)"].contains("'select a'"));
        assert!(d.statements["function public.f(text)"].contains("'select 1'"));
        assert_eq!(d.statements.get("view public.v").map(String::as_str), Some("create view v as select x from t"));
        // Under a search_path of its own, `t` may be another table: the rendering stays.
        assert!(!d.statements.contains_key("view other.w"));
    }

    /// Every place a statement names something, each name with the schema the path finds it in, and the
    /// rest of the text as it was.
    #[test]
    fn takes_a_declaration_with_its_names_in_full() {
        let mut schema = Schema::default();
        for id in ["table public.log", "type public.mode", "collation public.nocase", "operator class public.ops using btree", "schema public", "schema app", "table public.t", "table public.both", "table app.both", "table public.u", "table public.\"Odd\"", "column public.t.x", "type public.mood", "type public.d", "sequence public.s", "function public.f(integer)", "function app.f(text)", "function public.g()", "function public.lower(mood)", "view public.v", "index public.i", "trigger public.t.g", "policy public.t.p", "rule public.t.r", "publication pub"] {
            schema.add(crate::diff::Object { id: id.into(), create: vec!["rendered".into()], ..Default::default() });
        }
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<BTreeSet<_>>();
        let builtin = Builtin { relations: names(&["pg_class"]), types: names(&["text", "trigger", "int4"]), functions: names(&["lower", "log", "mode", "now", "count"]) };
        let path = ["public".to_string(), "app".to_string()];
        let read = |sql: &str| read(&schema, sql, sql, &path, Some(&builtin));
        let whole = |id: &str, sql: &str, full: &str| assert_eq!(read(sql).statements.get(id).map(String::as_str), Some(full), "{sql}");
        whole("view public.v", "create  view v as\n  select t.x, count(u.y) from t -- all\n  join \"Odd\" u on true;", "create  view public.v as\n  select t.x, count(u.y) from public.t -- all\n  join public.\"Odd\" u on true");
        // A WITH query hides a table of its name only where it is in scope.
        whole("view public.v", "create view v as with t as (select x from t) select 1 from t, u", "create view public.v as with t as (select x from public.t) select 1 from t, public.u");
        whole("view public.v", "create view v as with recursive t as (select 1 union select 2 from t) select (select 1 from t) from u", "create view public.v as with recursive t as (select 1 union select 2 from t) select (select 1 from t) from public.u");
        whole("view public.v", "create view app.v2 as select 1; create view v as select 'mood', mood 'ok', null::mood[] from app.t, only u", "create view public.v as select 'mood', public.mood 'ok', null::public.mood[] from app.t, only public.u");
        // A function of pg_catalog's has the name of neither a table nor an enum of the project's.
        whole("view public.v", "create view v as select null::mode from log", "create view public.v as select null::public.mode from public.log");
        whole("view public.v", "create view v as select t.x from t, u as k for update of t, k", "create view public.v as select t.x from public.t, public.u as k for update of t, k");
        whole("function public.f(integer)", "create function f(a u.y%type) returns text language sql as 'select 1'", "create function public.f(a public.u.y%type) returns text language sql as 'select 1'");
        whole("index public.i", "create index i on t (g(), x)", "create index i on public.t (public.g(), x)");
        whole("function public.g()", "create or replace function g() returns setof u language sql as $$ select * from u $$", "create or replace function public.g() returns setof public.u language sql as $$ select * from u $$");
        whole("trigger public.t.g", "create trigger g after insert on t for each row execute procedure g('t')", "create trigger g after insert on public.t for each row execute procedure public.g('t')");
        whole("policy public.t.p", "create policy p on t using (x in (select 1 from u))", "create policy p on public.t using (x in (select 1 from public.u))");
        whole("rule public.t.r", "create rule r as on insert to t do also insert into u values (new.x)", "create rule r as on insert to public.t do also insert into public.u values (new.x)");
        whole("publication pub", "create publication pub for table t, u (x)", "create publication pub for table public.t, public.u (x)");
        whole("type public.d", "create domain d as text default g()", "create domain public.d as text default public.g()");
        assert_eq!(read("create table t (x bigint default g() check (x > g()))").expressions.values().collect::<Vec<_>>(), ["public.g()"]);
        // What the text doesn't settle is the rendering's: a name two schemas have, a name in a string,
        // and a collation.
        for sql in ["create view v as select f(1)", "create view v as select 1 from both", "create view v as select pg_relation_size('t')", "create view v as select '\"Odd\"'::regclass", "create view v as select lower('x')", "create view v as select nextval('t_x_seq')", "create view v as select 't_pkey'::regclass", "create view v as select 't'::regclass", "create view v as select t.x collate nocase from t"] {
            assert_eq!(read(sql).statements.get("view public.v"), None, "{sql}");
        }
        assert_eq!(read("create index i on t (x collate nocase)").statements.get("index public.i"), None);
        assert_eq!(read("create index i on t (x ops)").statements.get("index public.i"), None);
        whole("view public.v", "create view v as select count('users'), 't'::text from t where x = 't'", "create view public.v as select count('users'), 't'::text from public.t where x = 't'");
        whole("view public.v", "create view v as select nextval('public.s')", "create view public.v as select nextval('public.s')");
    }

    #[test]
    fn reads_a_search_path_as_the_server_does() {
        assert_eq!(path_names(r#""$user", public"#), ["$user", "public"]);
        assert_eq!(path_names(r#"$user,App, "My ""App""" ,"""#), ["$user", "app", "My \"App\""]);
        assert!(path_names("").is_empty() && path_names("\"\"").is_empty());
    }

    #[test]
    fn keeps_a_statement_without_its_comments() {
        let sql = "-- the users\ncreate view v as select 1; /* after */ -- tail\n create index i on t (x) -- why\n;";
        let parsed = syntax::postgres::parse(sql, 0).unwrap();
        assert_eq!(&sql[source(sql, &parsed.protobuf.stmts[0]).unwrap()], "create view v as select 1");
        assert_eq!(&sql[source(sql, &parsed.protobuf.stmts[1]).unwrap()], "create index i on t (x)");
        assert_eq!(id_arguments("integer,\"a,b\",numeric)"), ["integer", "\"a,b\"", "numeric"]);
    }
}
