//! The clauses a query that returns a list takes at run time (`posts::filter!("title ilike :term", term = term)`):
//! the statement that has the database check one, around the query it filters or sorts, and what the module of
//! such a query holds for them (`reylo::List`).

use crate::types::enum_hash;
use crate::{Dialect, Driver};
use proc_macro2::{Literal, TokenStream};
use quote::quote;
use reylo_engine_core::api::Column;
use reylo_engine_core::lex::{body_end, is_comment, lex, with_end, Lexed, Style};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use syn::{Ident, LitStr};

/// What a clause does with the rows of its query.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Filter,
    OrderBy,
}

impl Kind {
    /// What stands before the clause in the query around the statement, past the name its rows have there, and after
    /// it in the one that checks it: a constant sort, which ends no `limit` the clause has, as `limit 5, 1` would.
    fn around(self, dialect: Dialect) -> (&'static str, &'static str) {
        match self {
            Kind::Filter => (" where (", ")"),
            Kind::OrderBy if dialect == Dialect::Clickhouse => (" order by ", ", tuple() asc"),
            Kind::OrderBy => (" order by ", ", (select null) asc"),
        }
    }
}

/// The module's name as the query around its statement names the rows, so that a clause's subquery can say
/// `posts.id`, in quotes, since it may be a word of SQL's.
fn rows_name(dialect: Dialect, module: &str) -> String {
    let name = module.strip_prefix("r#").unwrap_or(module);
    match dialect {
        Dialect::Mysql => format!("`{name}`"),
        Dialect::Sqlserver => format!("[{name}]"),
        _ => format!("\"{name}\""),
    }
}

/// A query's own `query!`, `filter!` and `order_by!`: what each needs of its module.
pub struct Queryable {
    /// The module's name, which is the name of the variable a clause goes on.
    pub name: String,
    /// The statement as the crate writes it, for one in its own code.
    pub statement: Option<LitStr>,
    /// The `.sql` file it is in, from the file the module is written to, for a generated one.
    pub file: String,
    /// What no other query in the build shares.
    id: u64,
}

impl Queryable {
    /// `at` says where in the build the module is: its crate, and its place in it, or for a generated one, its file.
    pub fn new(name: String, statement: Option<LitStr>, file: String, at: &[String]) -> Self {
        let id = enum_hash(&name, at);
        Queryable { name, statement, file, id }
    }

    /// Which query it is, as a type's argument. A generated module's file says no more than itself, though a package's
    /// library and its program can each hold it.
    fn id(&self) -> TokenStream {
        let id = Literal::u64_unsuffixed(self.id);
        match self.statement {
            Some(_) => quote!(#id),
            None => quote!({ ::reylo::__private::here(#id, ::core::option_env!("CARGO_CRATE_NAME"), ::core::option_env!("CARGO_BIN_NAME")) }),
        }
    }

    /// The macros of a query a clause can't go around, each an error that says `why`.
    pub(crate) fn refused(&self, why: &str, used: &BTreeSet<String>) -> TokenStream {
        let name = &self.name;
        macros(quote!(#name #why), used)
    }
}

/// The module's macros, but those whose names its own items have from outside it.
fn macros(query: TokenStream, used: &BTreeSet<String>) -> TokenStream {
    let own = [("query", quote!((__reylo_query query))), ("filter", quote!((__reylo_filter filter))), ("order_by", quote!((__reylo_order_by order_by)))];
    let own = own.into_iter().filter(|(name, _)| !used.contains(*name)).map(|(_, own)| own);
    quote!(::reylo::__private::queryable!($ [#query] #(#own)*);)
}

/// A clause as the database checks it.
pub struct Clause {
    kind: Kind,
    /// The statement to analyze: the query's own, with the clause around it.
    pub sql: String,
    /// Where the clause starts in it.
    pub start: usize,
    /// The names the query's own parameters have there.
    pub(crate) theirs: HashSet<String>,
}

/// What the run time writes of a clause: all of it, but for a sort on SQL Server, where each item is a part.
#[derive(Debug, PartialEq)]
pub(crate) struct Part {
    /// What the item sorts by, or nothing: SQL Server refuses one it sorts by already.
    by: String,
    /// The text up to the number of each value, and which value it is.
    pieces: Vec<(String, usize)>,
    /// The text after the last.
    rest: String,
}

fn of(dialect: Dialect) -> reylo_engine_core::dialect::Dialect {
    use reylo_engine_core::dialect::Dialect as Engine;
    match dialect {
        Dialect::Postgres => Engine::Postgres,
        Dialect::Sqlite => Engine::Sqlite,
        Dialect::Mysql => Engine::Mysql,
        Dialect::Sqlserver => Engine::Sqlserver,
        Dialect::Clickhouse => Engine::Clickhouse,
    }
}

/// `sql` up to its last token, without the comments and semicolons after it, nor a byte order mark before it, which a
/// database reads at the start of a statement alone.
fn body(dialect: Dialect, sql: &str) -> &str {
    let sql = sql.strip_prefix('\u{feff}').unwrap_or(sql);
    sql[..body_end(sql, of(dialect), None).unwrap_or(sql.len())].trim_end()
}

/// The `with` a query around `sql` goes after, on SQL Server, and the rest of it.
fn hoisted(dialect: Dialect, sql: &str) -> (&str, &str) {
    sql.split_at(if dialect == Dialect::Sqlserver { with_end(sql, of(dialect)).unwrap_or(0) } else { 0 })
}

/// Where a clause's text would end the parentheses around it, or the statement, if it would.
fn escapes(clause: &str, lexed: &Lexed) -> Option<usize> {
    let quoted = |at: usize| lexed.opaque.iter().any(|&(start, end)| start <= at && at < end);
    let mut open = Vec::new();
    for (at, c) in clause.char_indices().filter(|(at, c)| matches!(c, '(' | ')' | ';') && !quoted(*at)) {
        if c == '(' {
            open.push(at);
        } else if c == ';' || open.pop().is_none() {
            return Some(at);
        }
    }
    open.first().copied()
}

/// The query around `query`, the statement of the module `name`, that asks nothing of it, as a page or a count sends it.
pub fn around(dialect: Dialect, name: &str, query: &str) -> String {
    let (with, rest) = hoisted(dialect, body(dialect, query));
    format!("{with}select * from (\n{rest}\n) {}", rows_name(dialect, name))
}

/// The clause `text` of the query in the module `name`, whose statement is `query`, or why it is none, and where in it.
pub fn clause(dialect: Dialect, kind: Kind, name: &str, query: &str, text: &str) -> Result<Clause, (String, usize)> {
    let text = body(dialect, text);
    if text.trim().is_empty() {
        return Err(("write the clause's SQL, as `title = :title`".into(), 0));
    }
    let lexed = lex(text, of(dialect)).map_err(|e| (e.message, e.offset))?;
    if matches!(lexed.style, Style::Positional | Style::Mixed) {
        return Err(("name each value the clause takes, as `:title`".into(), lexed.placeholders.first().map_or(0, |p| p.start)));
    }
    if let Some(at) = escapes(text, &lexed) {
        return Err(("a clause closes each parenthesis it opens, and ends no statement".into(), at));
    }
    let query = body(dialect, query);
    let theirs = lex(query, of(dialect)).map_err(|e| (e.message, 0))?;
    // A value of the clause's is its own, though the query has one of the same name.
    let mine: BTreeSet<&str> = lexed.params.iter().map(String::as_str).collect();
    let mut prefix = String::new();
    while theirs.params.iter().any(|name| mine.contains(format!("{prefix}{name}").as_str())) {
        prefix.push_str("query_");
    }
    let renamed = |name: &str| format!("{prefix}{name}");
    // SQLite and SQL Server take one prefix to a statement, and ClickHouse one way to write a type. The clause's are its own.
    let sign = lexed.placeholders.first().and_then(|p| text[p.start..].chars().next()).filter(|c| matches!(c, ':' | '@' | '$'));
    let mut named = String::new();
    let mut at = 0;
    for placeholder in &theirs.placeholders {
        named.push_str(&query[at..placeholder.start]);
        let written = query[placeholder.start..placeholder.end].replacen(&placeholder.name, &renamed(&placeholder.name), 1);
        match sign {
            Some(sign) if written.starts_with([':', '@', '$']) => named.extend([sign.encode_utf8(&mut [0; 4]), &written[1..]]),
            Some(':') if written.starts_with('{') => {
                let (name, ty) = written.trim_matches(['{', '}']).split_once(':').unwrap_or_default();
                named.push_str(&format!(":{}::{}", name.trim(), ty.trim()));
            }
            _ => named.push_str(&written),
        }
        at = placeholder.end;
    }
    named.push_str(&query[at..]);
    let (before, after) = kind.around(dialect);
    let mut sql = around(dialect, name, &named) + before;
    let start = sql.len();
    sql.push_str(text);
    sql.push_str(after);
    Ok(Clause { kind, sql, start, theirs: theirs.params.iter().map(|name| renamed(name)).collect() })
}

/// The items of the sort `text`.
fn items(dialect: Dialect, text: &str) -> Option<Vec<&str>> {
    let lexed = lex(text, of(dialect)).ok()?;
    let (mut items, mut at, mut depth) = (Vec::new(), 0, 0);
    for (i, c) in text.char_indices().filter(|(i, _)| !lexed.opaque.iter().any(|(start, end)| start <= i && i < end)) {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                items.push(&text[at..i]);
                at = i + 1;
            }
            _ => {}
        }
    }
    items.push(&text[at..]);
    Some(items)
}

/// What the item of a T-SQL sort sorts by, one text for each way to write it: the column it is, else its expression.
/// Nothing for one that takes a value, which no other item is the same as.
fn sorts_by(item: &str, columns: &[&str]) -> Option<String> {
    let mut read = words(item)?;
    if read.len() > 1 && read.last().is_some_and(|last| ["asc", "desc"].iter().any(|direction| last.eq_ignore_ascii_case(direction))) {
        read.pop();
    }
    // Outside a subquery, whose tables have names of their own, each name is a column's, a function's or a keyword's, in
    // any case.
    let alone = !read.iter().any(|word| word.eq_ignore_ascii_case("select"));
    let mut by: Vec<String> = Vec::new();
    for (i, &word) in read.iter().enumerate() {
        // A name in quotes doubles the one that closes it.
        let quoted = |open: char, close: &str| word.strip_prefix(open).and_then(|rest| rest.strip_suffix(close)).map(|name| name.replace(&close.repeat(2), close));
        let name = quoted('[', "]").or_else(|| quoted('"', "\"")).unwrap_or_else(|| word.to_string());
        // As written first, where the database tells names apart by case.
        let column = columns.iter().find(|column| **column == name.as_str()).or_else(|| columns.iter().find(|column| column.to_lowercase() == name.to_lowercase()));
        match column.filter(|_| alone && read.get(i + 1) != Some(&"(")) {
            Some(column) => {
                if by.last().is_some_and(|last| last == ".") {
                    by.truncate(by.len().saturating_sub(2));
                }
                by.push(column.to_string());
            }
            None if alone && !word.starts_with(['\'', '[', '"']) => by.push(word.to_lowercase()),
            None => by.push(word.to_string()),
        }
    }
    let mut by = &by[..];
    while let Some((open, rest)) = by.split_first().filter(|(open, _)| *open == "(") {
        let mut depth = 1;
        let closes = rest.iter().position(|word| {
            depth += i32::from(word == open) - i32::from(word == ")");
            depth == 0
        });
        match closes {
            Some(end) if end + 1 == rest.len() => by = &rest[..end],
            _ => break,
        }
    }
    let counted = by.first().filter(|_| by.len() == 1).and_then(|n| columns.get(n.parse::<usize>().ok()?.checked_sub(1)?));
    Some(counted.map_or_else(|| by.join(" "), |column| column.to_string()))
}

/// The names, strings and signs of a T-SQL expression, without its spaces and comments; nothing where it takes a value.
fn words(text: &str) -> Option<Vec<&str>> {
    let lexed = lex(text, of(Dialect::Sqlserver)).ok().filter(|lexed| lexed.placeholders.is_empty())?;
    let named = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '#' | '@');
    let (mut words, mut at) = (Vec::new(), 0);
    while let Some(c) = text[at..].chars().next() {
        let quoted = lexed.opaque.iter().find(|(start, end)| *start == at && end > start);
        let end = match quoted {
            Some((_, end)) => *end,
            None if named(c) => text[at..].find(|c| !named(c)).map_or(text.len(), |length| at + length),
            None => at + c.len_utf8(),
        };
        if !c.is_whitespace() && !(quoted.is_some() && is_comment(&text[at..end])) {
            words.push(&text[at..end]);
        }
        at = end;
    }
    Some(words)
}

impl Clause {
    /// The clause's text as the database takes it, in the pieces its values' numbers stand between.
    pub(crate) fn parts(&self, dialect: Dialect, analysis: &Value) -> Option<Vec<Part>> {
        let rewritten = &analysis["rewritten"];
        let sql = rewritten["sql"].as_str()?;
        let (before, after) = self.kind.around(dialect);
        // What the placeholders before the clause, and the spaces written beside some, add to the text.
        let spans: Vec<(usize, usize, usize, usize)> = serde_json::from_value(rewritten["spans"].clone()).ok()?;
        let inserted: Vec<(usize, usize, usize)> = serde_json::from_value(rewritten["inserted"].clone()).unwrap_or_default();
        let grown = |(from, to, start, end): (usize, usize, usize, usize)| if to <= self.start && from < self.start { (end - start) as isize - (to - from) as isize } else { 0 };
        let added: isize = spans.into_iter().map(grown).sum::<isize>() + inserted.into_iter().map(|(at, start, end)| grown((at, at, start, end))).sum::<isize>();
        let start = self.start.checked_add_signed(added)?;
        let end = sql.len().checked_sub(after.len())?;
        if !sql.get(..start)?.ends_with(before) || !sql.get(end..)?.eq(after) {
            return None;
        }
        let order: Vec<&str> = rewritten["order"].as_array()?.iter().filter_map(Value::as_str).filter(|name| !self.theirs.contains(*name)).collect();
        let clause = sql.get(start..end)?;
        let columns: Vec<&str> = analysis["columns"].as_array().into_iter().flatten().filter_map(|column| column["name"].as_str()).collect();
        let items = if (dialect, self.kind) == (Dialect::Sqlserver, Kind::OrderBy) { items(dialect, clause)? } else { vec![clause] };
        let mut tokens = rewritten["tokens"].as_array().into_iter().flatten().filter(|token| token["start"].as_u64().is_some_and(|at| at as usize >= start)).enumerate().peekable();
        let mut parts = Vec::new();
        let mut at = start;
        for item in &items {
            let ends = at + item.len();
            let (mut pieces, mut text) = (Vec::new(), String::new());
            while let Some((n, token)) = tokens.next_if(|(_, token)| token["start"].as_u64().is_some_and(|at| (at as usize) < ends)) {
                let (from, to) = (token["start"].as_u64()? as usize, token["end"].as_u64()? as usize);
                text.push_str(sql.get(at..from)?);
                let written = sql.get(from..to)?;
                // What a placeholder has around its number.
                let (before, after) = match dialect {
                    Dialect::Postgres => ("$", String::new()),
                    Dialect::Mysql | Dialect::Sqlite => ("?", String::new()),
                    Dialect::Sqlserver => ("@p_", String::new()),
                    Dialect::Clickhouse => ("{reylo_", format!(":{}", written.split_once(':')?.1)),
                };
                text.push_str(before);
                let value = match dialect {
                    // Each `?` is a value of its own.
                    Dialect::Mysql => n,
                    _ => order.iter().position(|name| token["name"] == **name)?,
                };
                pieces.push((std::mem::replace(&mut text, after), value));
                at = to;
            }
            text.push_str(sql.get(at..ends)?);
            let by = if (dialect, self.kind) == (Dialect::Sqlserver, Kind::OrderBy) { sorts_by(item, &columns).unwrap_or_default() } else { String::new() };
            parts.push(Part { by, pieces, rest: text });
            // Past its comma.
            at = ends + 1;
        }
        Some(parts)
    }
}

/// Whether a diagnostic is its database's of a column that isn't there.
pub fn lacks_column(diagnostic: &Value) -> bool {
    let said = |text: &str| diagnostic["message"].as_str().is_some_and(|message| message.contains(text));
    said("(42703)") || said("ER_BAD_FIELD_ERROR") || said("no such column") || said("Invalid column name") || said("UNKNOWN_IDENTIFIER")
}

/// Why a statement that returns a list takes no clauses, if it takes none: a query around it would undo what it
/// says of its rows, or couldn't name them.
fn refusal(name: &str, dialect: Dialect, analysis: &Value, columns: &[Column]) -> Option<String> {
    let outer = &analysis["outer"];
    let says = |key: &str| outer[key] == true;
    // ClickHouse knows a value by its name, and those of the clauses are named by their places.
    let numbered = |name: &&str| name.strip_prefix("reylo_").is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()));
    if let Some(name) = analysis["rewritten"]["order"].as_array().into_iter().flatten().filter_map(Value::as_str).find(numbered).filter(|_| dialect == Dialect::Clickhouse) {
        return Some(format!("it names a parameter {name}, as Reylo names a filter's: give it another name"));
    }
    let why = if outer.is_null() && matches!(analysis["kind"].as_str(), Some("insert" | "update" | "delete" | "merge")) {
        format!("it writes, so run it as {name}::Query")
    } else if outer.is_null() {
        match dialect {
            Dialect::Sqlserver => "Reylo adds to a statement it reads as one select, with no `option` or `for` at its end".to_string(),
            _ => "Reylo adds to a statement it reads as one select, and it doesn't read this one so".into(),
        }
    } else if says("limit") {
        "its statement ends with a page of its own, so leave that out and page with .limit() and .offset()".into()
    } else if says("picks") {
        let by = if dialect == Dialect::Clickhouse { "`distinct on` or `limit by`" } else { "`distinct on`" };
        format!("its statement ends with an order by, which a query around it need not keep: put the statement in a `from` of its own, since its {by} keeps rows by that order, and sort with {name}::order_by!")
    } else if says("order") {
        format!("its statement ends with an order by, which a query around it need not keep, so leave that out and sort with {name}::order_by!")
    } else if says("lock") {
        "its statement locks the rows it reads, which would lock those a filter leaves out too".into()
    } else if says("writes") {
        "its statement writes in its `with`, which a database takes only at the top of a statement".into()
    } else {
        // A database compares a column's name without regard to case, but for Postgres and ClickHouse.
        let mut seen = HashSet::new();
        let exact = matches!(dialect, Dialect::Postgres | Dialect::Clickhouse);
        let twice = columns.iter().find(|c| !seen.insert(if exact { c.name.clone() } else { c.name.to_lowercase() }))?;
        format!("it returns two columns named {:?}: name one with `as`", twice.name)
    };
    Some(why)
}

/// The driver's name in a module's macros, and as a type.
fn on(dialect: Dialect, driver: Driver) -> (&'static str, TokenStream) {
    match (driver, dialect) {
        (Driver::TokioPostgres, _) => ("tokio-postgres", quote!(::reylo::__private::tokio::TokioPostgres)),
        (Driver::Tiberius, _) => ("tiberius", quote!(::reylo::__private::tds::Tiberius)),
        (Driver::Clickhouse, _) => ("clickhouse", quote!(::reylo::__private::ch::ClickHouse)),
        (Driver::Sqlx, Dialect::Mysql) => ("sqlx", quote!(::reylo::sqlx::MySql)),
        (Driver::Sqlx, Dialect::Sqlite) => ("sqlx", quote!(::reylo::sqlx::Sqlite)),
        (Driver::Sqlx, _) => ("sqlx", quote!(::reylo::sqlx::Postgres)),
    }
}

const DIALECTS: [(&str, Dialect); 5] = [("postgres", Dialect::Postgres), ("mysql", Dialect::Mysql), ("sqlite", Dialect::Sqlite), ("sqlserver", Dialect::Sqlserver), ("clickhouse", Dialect::Clickhouse)];
const DRIVERS: [(&str, Driver); 4] = [("sqlx", Driver::Sqlx), ("tokio-postgres", Driver::TokioPostgres), ("tiberius", Driver::Tiberius), ("clickhouse", Driver::Clickhouse)];

/// The dialect and the driver a module's macros name.
pub fn named(dialect: &str, driver: &str) -> Option<(Dialect, Driver)> {
    Some((DIALECTS.iter().find(|(name, _)| *name == dialect)?.1, DRIVERS.iter().find(|(name, _)| *name == driver)?.1))
}

/// What binds the values of a query or of a clause, in the order the statement numbers them.
pub(crate) struct Values<'a> {
    pub dialect: Dialect,
    pub driver: Driver,
    /// A `let` for each, where the driver's arguments borrow it, and each argument.
    pub made: &'a [TokenStream],
    pub args: &'a [TokenStream],
}

impl Values<'_> {
    /// The impl that binds them from `params`, a struct with a field for each parameter.
    fn binds(&self, params: &TokenStream) -> TokenStream {
        let Values { made, args, .. } = self;
        let on = on(self.dialect, self.driver).1;
        let to = match self.driver {
            Driver::Sqlx => quote!(#(::reylo::sqlx::Arguments::add(to, #args)?;)*),
            Driver::Clickhouse => quote!(#(to.push(#args);)*),
            Driver::TokioPostgres | Driver::Tiberius => quote!(#(#made)* #(to.push(#args.owned());)*),
        };
        quote! {
            impl ::reylo::__private::Binds<#on> for #params {
                #[allow(unused_variables)]
                fn bind<'q>(&'q self, to: &mut <#on as ::reylo::__private::Lists>::Arguments<'q>) -> ::core::result::Result<(), ::reylo::__private::BoxError> {
                    #to
                    ::core::result::Result::Ok(())
                }
            }
        }
    }

    /// The parameters of `clause` as the clause.
    pub fn clause(&self, clause: &Clause, id: &TokenStream, analysis: &Value) -> Option<TokenStream> {
        let (binds, on) = (self.binds(&quote!(Params)), on(self.dialect, self.driver).1);
        let parts = clause.parts(self.dialect, analysis)?.into_iter().map(|Part { by, pieces, rest }| {
            let pieces = pieces.iter().map(|(text, value)| {
                let value = Literal::usize_unsuffixed(*value);
                quote!((#text, #value))
            });
            quote!((#by, &[#(#pieces),*], #rest))
        });
        let count = Literal::usize_unsuffixed(self.args.len());
        Some(quote! {
            #binds
            impl Params {
                pub fn clause(self) -> ::reylo::__private::Clause<#on, ::reylo::__private::Of<#id>> {
                    ::reylo::__private::Clause::new(&[#(#parts),*], #count, self)
                }
            }
        })
    }
}

/// A parameter, as a list keeps it.
pub(crate) struct Field {
    pub name: Ident,
    /// Its type there, which borrows no text.
    pub kept: TokenStream,
    /// Whether it is text the struct borrows, and that text may be null.
    pub text: Option<bool>,
}

/// What a module holds for clauses, where its statement returns a list.
pub(crate) struct Module<'a> {
    pub query: &'a Queryable,
    pub values: Values<'a>,
    pub analysis: &'a Value,
    pub columns: &'a [Column],
    pub fields: &'a [Field],
    /// The constant that holds the statement as it is sent.
    pub statement: &'a TokenStream,
    /// The comment that names the statement's file, or nothing.
    pub source: String,
    /// Whether the module has no type named `List` for a column of its own.
    pub names_list: bool,
    /// The names its own items have from outside it ([`crate::Overrides::used`]).
    pub used: &'a BTreeSet<String>,
}

impl Module<'_> {
    pub fn items(&self) -> TokenStream {
        let Module { query, values, analysis, fields, statement, source, .. } = self;
        let (dialect, driver) = (values.dialect, values.driver);
        let written = DIALECTS.iter().find(|(_, d)| *d == dialect).map_or("", |(name, _)| name);
        let (name, file, id) = (&query.name, &query.file, query.id());
        let (driver, on) = on(dialect, driver);
        let params = fields.iter().map(|Field { name, text, .. }| match text {
            None => quote!(#name),
            Some(false) => quote!(#name = str),
            Some(true) => quote!(#name = Option),
        });
        if let Some(why) = refusal(name, dialect, analysis, self.columns) {
            return query.refused(&why, self.used);
        }
        let statement_text = query.statement.as_ref().map(|statement| quote!(#statement));
        let macros = macros(quote!(#name #id #written #driver #file (#statement_text) (#(#params),*)), self.used);
        let text = analysis["rewritten"]["sql"].as_str().unwrap_or_default();
        let text = text[..analysis["outer"]["end"].as_u64().map_or(text.len(), |end| end as usize)].trim_end();
        let (with, body) = hoisted(dialect, text);
        let count = Literal::usize_unsuffixed(values.args.len());
        let read = if driver == "sqlx" { quote!(__reylo_decode) } else { quote!((__REYLO_COLUMNS, __reylo_decode)) };
        // The query's own struct, but where that borrows text.
        let borrows = fields.iter().any(|field| field.text.is_some());
        let kept = if borrows { quote!(__ReyloParams) } else { quote!(Params) };
        let (names, types): (Vec<_>, Vec<_>) = fields.iter().map(|field| (&field.name, &field.kept)).unzip();
        let places = (0..names.len()).map(syn::Index::from);
        let own = borrows.then(|| {
            quote! {
                /// The query's parameters as its list keeps them.
                #[doc(hidden)]
                pub struct __ReyloParams { #(#names: #types,)* }
            }
        });
        let binds = values.binds(&kept);
        let list = self.names_list.then(|| {
            let doc = format!(" What `{name}::query!` makes: this query, to filter, sort and page as it runs.");
            quote!(#[doc = #doc] #[allow(dead_code)] pub type List = ::reylo::List<#on, #kept, Row>;)
        });
        let rows = rows_name(dialect, name);
        quote! {
            #macros
            #list
            #own
            #binds
            impl ::reylo::__private::Listed<#on> for #kept {
                type Id = ::reylo::__private::Of<#id>;
                const STATEMENT: ::reylo::__private::Statement = ::reylo::__private::Statement { with: #with, body: #body, name: #rows, sent: #statement, source: #source, values: #count };
            }
            impl ::reylo::__private::Starts<#kept, (#(#types,)*)> for ::reylo::__private::Of<#id> {
                #[allow(unused_variables)]
                fn start(values: (#(#types,)*)) -> #kept {
                    // By its place, since a name here could be a constant's of the crate.
                    #kept { #(#names: values.#places),* }
                }
            }
            impl #kept {
                #[doc(hidden)]
                #[allow(dead_code, private_interfaces)]
                pub fn __list(self) -> ::reylo::List<#on, Self, Row> {
                    ::reylo::List::__new(self, #read)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clause_is_checked_around_its_query() {
        let query = "select id, title from posts where user_id = :id;\n-- newest\n";
        let checked = |kind, text: &str| clause(Dialect::Postgres, kind, "posts", query, text).map(|c| (c.sql, c.start)).map_err(|(why, at)| (why.split([',', ' ']).next().unwrap_or_default().to_string(), at));
        let (sql, start) = checked(Kind::Filter, "title = :title -- as written").unwrap();
        assert_eq!(sql, "select * from (\nselect id, title from posts where user_id = :id\n) \"posts\" where (title = :title)");
        assert_eq!(&sql[start..start + 5], "title");
        // A value of the clause's own, where the query has one of its name, and one of the name that would give it.
        let both = clause(Dialect::Postgres, Kind::Filter, "r#type", "select id from t where a = :id and b = :query_id", "id < :id").unwrap();
        assert!(both.sql.contains("a = :query_id and b = :query_query_id\n") && both.sql.ends_with("(id < :id)"), "{}", both.sql);
        assert_eq!(checked(Kind::OrderBy, "id = :id desc, title").unwrap().0, "select * from (\nselect id, title from posts where user_id = :query_id\n) \"posts\" order by id = :id desc, title, (select null) asc");
        for (text, at) in [("true) or (true", 4), ("(title = 'a'", 0), ("true; delete from posts where (true", 4), ("title = $1", 8), ("  ", 0), ("title = 'a", 8)] {
            assert_eq!(checked(Kind::Filter, text).unwrap_err().1, at, "{text}");
        }
        assert!(checked(Kind::Filter, "title = ') ; ('").is_ok());
        // A file's byte order mark, which only the start of a statement may have.
        assert_eq!(around(Dialect::Mysql, "posts", "\u{feff}select 1 as n;"), "select * from (\nselect 1 as n\n) `posts`");
        // ClickHouse takes one way to write a type to a statement.
        let either = |text| clause(Dialect::Clickhouse, Kind::Filter, "posts", "select id from posts where id > {after: Array(Int32)}", text).unwrap().sql;
        assert!(either("id < :id::Int32").contains("id > :after::Array(Int32)\n") && either("id < {id:Int32}").contains("id > {after: Array(Int32)}\n"));
        // SQL Server takes a `with` before the query around it alone.
        let with = clause(Dialect::Sqlserver, Kind::Filter, "r#type", ";with a as (select @a as n) select n from a", "n = :n").unwrap();
        assert_eq!(with.sql, ";with a as (select :a as n) select * from (\nselect n from a\n) [type] where (n = :n)");
    }

    /// Each part of a sort on SQL Server: what it sorts by, and its text with which value each number is.
    fn clause_of_a_sort(text: &str) -> Vec<(String, String)> {
        use reylo_engine_core::lex::{rewrite, Target};
        let sort = clause(Dialect::Sqlserver, Kind::OrderBy, "posts", "select id, title from posts where b = @x", text).unwrap();
        let rewritten = rewrite(&sort.sql, &lex(&sort.sql, of(Dialect::Sqlserver)).unwrap(), Target::AtNumbered);
        let parts = sort.parts(Dialect::Sqlserver, &serde_json::json!({ "rewritten": rewritten, "columns": [{ "name": "id" }, { "name": "title" }] })).unwrap();
        parts.into_iter().map(|part| (part.by, part.pieces.iter().map(|(text, value)| format!("{text}#{value}")).collect::<String>() + &part.rest)).collect()
    }

    #[test]
    fn a_statement_that_takes_no_clauses_says_why() {
        let columns: Vec<Column> = serde_json::from_value(serde_json::json!([{ "name": "id", "type": { "kind": "integer" } }])).unwrap();
        let why = |dialect, kind: &str, outer: Value| refusal("posts", dialect, &serde_json::json!({ "kind": kind, "outer": outer, "rewritten": { "order": [] } }), &columns).unwrap_or_default();
        // `returning` gives a write a list too.
        for kind in ["insert", "update", "delete", "merge"] {
            assert_eq!(why(Dialect::Postgres, kind, Value::Null), "it writes, so run it as posts::Query");
        }
        assert!(why(Dialect::Postgres, "other", Value::Null).contains("doesn't read this one so") && why(Dialect::Sqlserver, "select", Value::Null).contains("`option`"));
        for (said, reason) in [("limit", "a page of its own"), ("order", "sort with posts::order_by!"), ("picks", "`distinct on`"), ("lock", "locks the rows"), ("writes", "writes in its `with`")] {
            assert!(why(Dialect::Postgres, "select", serde_json::json!({ (said): true })).contains(reason), "{said}");
        }
        assert_eq!(why(Dialect::Postgres, "select", serde_json::json!({})), "");
    }

    #[test]
    fn a_clauses_values_are_numbered_as_its_database_binds_them() {
        use reylo_engine_core::lex::{rewrite_with, Target};
        let pieces = |dialect, target, text: &str| {
            let query = if dialect == Dialect::Clickhouse { "select a from t where b = {b_of_the_query:String}" } else { "select a from t where b = :b_of_the_query" };
            let filter = clause(dialect, Kind::Filter, "r#type", query, text).unwrap();
            // ClickHouse's engine writes each one's type.
            let typed = |name: &str, written: &str| if dialect == Dialect::Clickhouse { format!("{{{name}:Array(String)}}") } else { written.into() };
            let rewritten = rewrite_with(&filter.sql, &lex(&filter.sql, of(dialect)).unwrap(), target, &typed);
            let [Part { by, pieces, rest }] = &filter.parts(dialect, &serde_json::json!({ "rewritten": rewritten })).unwrap()[..] else { panic!("{text}") };
            assert_eq!(by, "");
            (pieces.iter().map(|(text, value)| format!("{text}#{value}")).collect::<String>(), rest.clone())
        };
        let clause = "a = :x or a > :y or :x is null";
        assert_eq!(pieces(Dialect::Postgres, Target::Dollar, clause), ("a = $#0 or a > $#1 or $#0".into(), " is null".into()));
        assert_eq!(pieces(Dialect::Mysql, Target::Question, clause), ("a = ?#0 or a > ?#1 or ?#2".into(), " is null".into()));
        assert_eq!(pieces(Dialect::Sqlserver, Target::AtNumbered, clause), ("a = @p_#0 or a > @p_#1 or @p_#0".into(), " is null".into()));
        assert_eq!(pieces(Dialect::Clickhouse, Target::Braced, &clause.replace(":x", "{x:Array(String)}").replace(":y", "{y: Array(String)}")), ("a = {reylo_#0:Array(String)} or a > {reylo_#1:Array(String)} or {reylo_#0".into(), ":Array(String)} is null".into()));
        // SQL Server's sorts have a part to each item, with what it sorts by.
        let sort = clause_of_a_sort("[ID] desc, posts.title , iif(id > @x, 1, 2), id + @y desc, lower(id)");
        assert_eq!(sort, [("id", "[ID] desc"), ("title", " posts.title "), ("", " iif(id > @p_#0, 1, 2)"), ("", " id + @p_#1 desc"), ("lower ( id )", " lower(id)")].map(|(by, text)| (by.to_string(), text.to_string())));
        for (item, by) in [
            ("id /* a, b */ desc", "id"), ("-- newest\n id DESC", "id"), ("((posts.[Id])) asc", "id"), ("2 desc", "title"), ("[id]desc", "id"), ("iddesc", "iddesc"),
            ("(id) + (1)", "( id ) + ( 1 )"), ("title collate Latin1_General_BIN desc", "title collate latin1_general_bin"),
            // One expression, however it is spaced and capitalized.
            ("LOWER( posts.Title )", "lower ( title )"), ("lower(/* its title */ [title])", "lower ( title )"),
            ("case when ID\n is null then 'A' else title end desc", "case when id is null then 'A' else title end"),
            // Another table's names keep their case.
            ("(select max(c.Id) from C c where c.post = posts.id)", "select max ( c . Id ) from C c where c . post = posts . id"),
        ] {
            assert_eq!(sorts_by(item, &["id", "title"]).as_deref(), Some(by), "{item}");
        }
        // The corpus the TypeScript writer is held to as well: each list's items sort by one thing, and no two lists by the same.
        let corpus: Value = serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../engine/core/tests/sqlserver-sorts.json")).expect("the shared cases")).unwrap();
        let texts = |of: &Value| of.as_array().unwrap().iter().map(|text| text.as_str().unwrap().replace("ROWS", "posts")).collect::<Vec<_>>();
        let (columns, mut seen) = (texts(&corpus["columns"]), HashSet::new());
        for list in corpus["same"].as_array().unwrap() {
            let by: HashSet<_> = texts(list).iter().map(|item| sorts_by(item, &columns.iter().map(String::as_str).collect::<Vec<_>>()).expect("an item with no value")).collect();
            assert_eq!(by.len(), 1, "{list} sorts by {by:?}");
            assert!(seen.insert(by.into_iter().next().unwrap()), "{list} sorts by what another list does");
        }
        // A string that holds what stands before a clause is the clause's own.
        assert_eq!(pieces(Dialect::Sqlite, Target::Numbered, "a = '\n) \"type\" where (' or a = :x"), ("a = '\n) \"type\" where (' or a = ?#0".into(), String::new()));
    }
}
